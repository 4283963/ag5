use anyhow::{Context, Result};
use chrono::{DateTime, NaiveDateTime, Utc};
use clap::Parser;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

#[derive(Parser, Debug)]
#[command(author, version, about, long_about = None)]
struct Cli {
    #[arg(short, long, help = "输入目录路径，包含原始检测数据文件")]
    input_dir: PathBuf,

    #[arg(short, long, help = "输出文件路径（不含扩展名）")]
    output: PathBuf,

    #[arg(short, long, default_value = "json", help = "输出格式: json 或 csv")]
    format: String,

    #[arg(long, default_value = "rejected", help = "废件文件夹路径，用于存放异常数据")]
    rejected_dir: PathBuf,
}

fn normalize_path(path_str: &str) -> PathBuf {
    let path_str = path_str.trim();
    
    let path_str = path_str
        .replace('\\', "/")
        .replace("//", "/");
    
    let path_str = path_str.trim_end_matches('/');
    
    let path = Path::new(path_str);
    
    let mut normalized = PathBuf::new();
    
    for component in path.components() {
        match component {
            Component::ParentDir => {
                if normalized.components().count() > 0 {
                    normalized.pop();
                }
            }
            Component::CurDir => {}
            _ => {
                normalized.push(component.as_os_str());
            }
        }
    }
    
    if normalized.is_relative() {
        if let Ok(cwd) = std::env::current_dir() {
            normalized = cwd.join(normalized);
        }
    }
    
    normalized
}

fn validate_input_dir(input_dir: &Path) -> Result<()> {
    if !input_dir.exists() {
        return Err(anyhow::anyhow!(
            "错误: 输入目录不存在: {:?}\n\
             请检查路径是否正确，或使用绝对路径。",
            input_dir
        ));
    }
    
    if !input_dir.is_dir() {
        return Err(anyhow::anyhow!(
            "错误: 输入路径不是一个目录: {:?}\n\
             请指定包含检测数据文件的目录路径。",
            input_dir
        ));
    }
    
    if let Err(e) = fs::read_dir(input_dir) {
        return Err(anyhow::anyhow!(
            "错误: 无法读取输入目录: {:?}\n\
             详细信息: {}\n\
             请检查目录权限。",
            input_dir, e
        ));
    }
    
    Ok(())
}

fn ensure_output_dir(output_path: &Path) -> Result<()> {
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            println!("提示: 输出目录不存在，正在创建: {:?}", parent);
            fs::create_dir_all(parent)
                .with_context(|| format!("创建输出目录失败: {:?}", parent))?;
        }
    }
    Ok(())
}

fn validate_format(format: &str) -> Result<()> {
    let valid_formats = ["json", "csv", "both"];
    if !valid_formats.contains(&format.to_lowercase().as_str()) {
        return Err(anyhow::anyhow!(
            "错误: 不支持的输出格式: {}\n\
             支持的格式: json, csv, both",
            format
        ));
    }
    Ok(())
}

fn print_big_warning(sample_id: &str, instrument_id: &str, timestamp: &str) {
    let border = "═".repeat(70);
    let warning_msg = format!("⚠️  异常警告: 样本 {} 检测数据异常  ⚠️", sample_id);
    let padding_len = (70 - warning_msg.chars().count()) / 2;
    let padding = " ".repeat(padding_len.max(0));
    
    println!();
    println!("{}", border);
    println!("║{}║", " ".repeat(68));
    println!("║{}{}{}║", padding, warning_msg, padding);
    println!("║{}║", " ".repeat(68));
    println!("║  检测仪器: {:<58}║", instrument_id);
    println!("║  检测时间: {:<58}║", timestamp);
    println!("║  异常原因: 连续5个波段吸光度值完全相同，数据可疑         ║");
    println!("║  可能原因: 检测药水失效 / 仪器探头未清洗 / 仪器故障       ║");
    println!("║  处理结果: 该数据已被隔离到废件文件夹，不纳入统计         ║");
    println!("║{}║", " ".repeat(68));
    println!("{}", border);
    println!();
}

fn detect_suspicious_absorbance(wavelength_absorbance: &BTreeMap<u32, f64>) -> bool {
    let absorbances: Vec<&f64> = wavelength_absorbance.values().collect();
    
    if absorbances.len() < 5 {
        return false;
    }
    
    for i in 0..=absorbances.len().saturating_sub(5) {
        let window = &absorbances[i..i + 5];
        let first = window[0];
        
        let all_equal = window.iter().all(|&&v| {
            (v - first).abs() < f64::EPSILON
        });
        
        if all_equal {
            return true;
        }
    }
    
    false
}

#[derive(Debug, Serialize, Clone)]
struct RejectedData {
    sample_id: String,
    instrument_id: String,
    timestamp: String,
    wavelength_absorbance: BTreeMap<u32, f64>,
    rejection_reason: String,
    detected_at: DateTime<Utc>,
}

fn write_rejected_data(rejected_data: &[RejectedData], rejected_dir: &Path) -> Result<usize> {
    if rejected_data.is_empty() {
        return Ok(0);
    }
    
    fs::create_dir_all(rejected_dir)
        .with_context(|| format!("创建废件文件夹失败: {:?}", rejected_dir))?;
    
    let timestamp = Utc::now().format("%Y%m%d_%H%M%S");
    let json_path = rejected_dir.join(format!("rejected_{}.json", timestamp));
    
    let file = File::create(&json_path)
        .with_context(|| format!("创建废件数据文件失败: {:?}", json_path))?;
    
    serde_json::to_writer_pretty(file, &rejected_data)
        .context("写入废件数据失败")?;
    
    let csv_path = rejected_dir.join(format!("rejected_{}.csv", timestamp));
    let mut writer = csv::Writer::from_path(&csv_path)
        .with_context(|| format!("创建废件 CSV 文件失败: {:?}", csv_path))?;
    
    writer.write_record(&[
        "sample_id", "instrument_id", "timestamp", 
        "rejection_reason", "detected_at", "wavelength_count"
    ])?;
    
    for item in rejected_data {
        writer.write_record(&[
            &item.sample_id,
            &item.instrument_id,
            &item.timestamp,
            &item.rejection_reason,
            &item.detected_at.to_rfc3339(),
            &item.wavelength_absorbance.len().to_string(),
        ])?;
    }
    
    writer.flush()?;
    
    println!("提示: 已将 {} 条异常数据隔离到废件文件夹", rejected_data.len());
    println!("  - JSON: {:?}", json_path);
    println!("  - CSV: {:?}", csv_path);
    
    Ok(rejected_data.len())
}

#[derive(Debug, Deserialize, Serialize, Clone)]
struct RawSpectrumData {
    #[serde(rename = "sample_id")]
    sample_id: String,
    
    #[serde(rename = "instrument_id")]
    instrument_id: String,
    
    #[serde(rename = "timestamp")]
    timestamp: String,
    
    #[serde(rename = "wavelength_absorbance")]
    wavelength_absorbance: BTreeMap<u32, f64>,
}

#[derive(Debug, Serialize, Clone)]
struct AlignedSampleData {
    sample_id: String,
    timestamp: DateTime<Utc>,
    instruments: BTreeMap<String, InstrumentReading>,
    pesticide_index: f64,
    confidence: f64,
    quality_status: String,
}

#[derive(Debug, Serialize, Clone)]
struct InstrumentReading {
    instrument_id: String,
    wavelength_absorbance: BTreeMap<u32, f64>,
    signal_strength: f64,
}

#[derive(Debug, Serialize)]
struct AuditReport {
    report_id: String,
    generated_at: DateTime<Utc>,
    total_samples: usize,
    total_instruments: usize,
    samples: Vec<AlignedSampleData>,
}

fn parse_timestamp(ts: &str) -> Result<DateTime<Utc>> {
    let formats = [
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S%.3f",
        "%Y-%m-%dT%H:%M:%S%.3f",
    ];
    
    for fmt in &formats {
        if let Ok(naive) = NaiveDateTime::parse_from_str(ts, fmt) {
            return Ok(DateTime::from_naive_utc_and_offset(naive, Utc));
        }
    }
    
    if let Ok(dt) = ts.parse::<DateTime<Utc>>() {
        return Ok(dt);
    }
    
    Err(anyhow::anyhow!("无法解析时间戳: {}", ts))
}

fn read_raw_data_file(path: &Path) -> Result<Vec<RawSpectrumData>> {
    let content = fs::read_to_string(path)
        .with_context(|| format!("读取文件失败: {:?}", path))?;
    
    let ext = path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or("");
    
    match ext.to_lowercase().as_str() {
        "json" => {
            let data: Vec<RawSpectrumData> = serde_json::from_str(&content)
                .with_context(|| format!("解析 JSON 失败: {:?}", path))?;
            Ok(data)
        }
        "csv" => {
            parse_csv_data(&content)
        }
        _ => {
            if content.trim().starts_with('{') || content.trim().starts_with('[') {
                let data: Vec<RawSpectrumData> = serde_json::from_str(&content)
                    .with_context(|| format!("解析 JSON 失败: {:?}", path))?;
                Ok(data)
            } else {
                parse_csv_data(&content)
            }
        }
    }
}

fn parse_csv_data(content: &str) -> Result<Vec<RawSpectrumData>> {
    let mut reader = csv::Reader::from_reader(content.as_bytes());
    let mut results = Vec::new();
    
    for result in reader.records() {
        let record = result.context("读取 CSV 记录失败")?;
        if record.len() < 4 {
            continue;
        }
        
        let sample_id = record[0].to_string();
        let instrument_id = record[1].to_string();
        let timestamp = record[2].to_string();
        
        let mut wavelength_absorbance = BTreeMap::new();
        for i in (3..record.len()).step_by(2) {
            if i + 1 < record.len() {
                if let (Ok(wl), Ok(abs)) = (
                    record[i].parse::<u32>(),
                    record[i + 1].parse::<f64>()
                ) {
                    wavelength_absorbance.insert(wl, abs);
                }
            }
        }
        
        results.push(RawSpectrumData {
            sample_id,
            instrument_id,
            timestamp,
            wavelength_absorbance,
        });
    }
    
    Ok(results)
}

fn collect_all_data(input_dir: &Path) -> Result<Vec<RawSpectrumData>> {
    let mut all_data = Vec::new();
    let mut skipped_files = 0;
    let mut error_count = 0;
    
    let walker = WalkDir::new(input_dir)
        .into_iter()
        .filter_entry(|e| {
            let name = e.file_name().to_string_lossy();
            !name.starts_with('.')
        });
    
    for entry_result in walker {
        match entry_result {
            Ok(entry) => {
                if !entry.file_type().is_file() {
                    continue;
                }
                
                let path = entry.path();
                match read_raw_data_file(path) {
                    Ok(data) => {
                        all_data.extend(data);
                    }
                    Err(e) => {
                        eprintln!("警告: 跳过文件 {:?}: {}", path, e);
                        skipped_files += 1;
                    }
                }
            }
            Err(e) => {
                eprintln!("警告: 遍历时出错: {}", e);
                error_count += 1;
            }
        }
    }
    
    if skipped_files > 0 {
        println!("提示: 跳过了 {} 个无法解析的文件", skipped_files);
    }
    if error_count > 0 {
        println!("提示: 遍历过程中出现 {} 个错误", error_count);
    }
    
    Ok(all_data)
}

fn calculate_pesticide_index(readings: &BTreeMap<String, InstrumentReading>) -> (f64, f64, String) {
    let key_wavelengths = [245, 280, 320, 450, 550];
    let mut total_index = 0.0;
    let mut count = 0;
    let mut signal_sum = 0.0;
    
    for reading in readings.values() {
        signal_sum += reading.signal_strength;
        
        for &wl in &key_wavelengths {
            if let Some(&abs) = reading.wavelength_absorbance.get(&wl) {
                total_index += abs;
                count += 1;
            }
        }
    }
    
    let avg_index = if count > 0 { total_index / count as f64 } else { 0.0 };
    let avg_signal = if readings.len() > 0 { signal_sum / readings.len() as f64 } else { 0.0 };
    
    let status = if avg_index > 0.8 {
        "HIGH_RISK"
    } else if avg_index > 0.5 {
        "MEDIUM_RISK"
    } else if avg_index > 0.2 {
        "LOW_RISK"
    } else {
        "SAFE"
    }.to_string();
    
    (avg_index, avg_signal, status)
}

fn align_and_merge_data(
    raw_data: Vec<RawSpectrumData>
) -> Result<(Vec<AlignedSampleData>, Vec<RejectedData>)> {
    let mut sample_time_map: BTreeMap<(String, DateTime<Utc>), BTreeMap<String, InstrumentReading>> = BTreeMap::new();
    let mut instruments = std::collections::HashSet::new();
    let mut rejected_data = Vec::new();
    let mut warned_samples = std::collections::HashSet::new();
    
    for raw in raw_data {
        let is_suspicious = detect_suspicious_absorbance(&raw.wavelength_absorbance);
        
        if is_suspicious {
            let sample_key = (raw.sample_id.clone(), raw.instrument_id.clone(), raw.timestamp.clone());
            
            if !warned_samples.contains(&sample_key) {
                print_big_warning(&raw.sample_id, &raw.instrument_id, &raw.timestamp);
                warned_samples.insert(sample_key);
            }
            
            rejected_data.push(RejectedData {
                sample_id: raw.sample_id.clone(),
                instrument_id: raw.instrument_id.clone(),
                timestamp: raw.timestamp.clone(),
                wavelength_absorbance: raw.wavelength_absorbance,
                rejection_reason: "连续5个波段吸光度值完全相同，数据可疑".to_string(),
                detected_at: Utc::now(),
            });
            
            continue;
        }
        
        let ts = parse_timestamp(&raw.timestamp)?;
        instruments.insert(raw.instrument_id.clone());
        
        let avg_abs: f64 = raw.wavelength_absorbance.values().sum::<f64>() 
            / raw.wavelength_absorbance.len().max(1) as f64;
        
        let reading = InstrumentReading {
            instrument_id: raw.instrument_id.clone(),
            wavelength_absorbance: raw.wavelength_absorbance,
            signal_strength: avg_abs,
        };
        
        sample_time_map
            .entry((raw.sample_id, ts))
            .or_insert_with(BTreeMap::new)
            .insert(raw.instrument_id, reading);
    }
    
    let mut aligned_data = Vec::new();
    
    for ((sample_id, timestamp), readings) in sample_time_map {
        let (pesticide_index, confidence, quality_status) = calculate_pesticide_index(&readings);
        
        aligned_data.push(AlignedSampleData {
            sample_id,
            timestamp,
            instruments: readings,
            pesticide_index,
            confidence,
            quality_status,
        });
    }
    
    Ok((aligned_data, rejected_data))
}

fn generate_report_id() -> String {
    format!("AUDIT-{}-{}", 
        Utc::now().format("%Y%m%d"),
        uuid::Uuid::new_v4().as_simple()
    )
}

fn output_report(report: &AuditReport, output_path: &Path, format: &str) -> Result<()> {
    match format.to_lowercase().as_str() {
        "json" => {
            let json_path = output_path.with_extension("json");
            let file = File::create(&json_path)
                .with_context(|| format!("创建输出文件失败: {:?}", json_path))?;
            serde_json::to_writer_pretty(file, report)
                .context("写入 JSON 失败")?;
            println!("JSON 报告已生成: {:?}", json_path);
        }
        "csv" => {
            let csv_path = output_path.with_extension("csv");
            let mut writer = csv::Writer::from_path(&csv_path)
                .with_context(|| format!("创建 CSV 文件失败: {:?}", csv_path))?;
            
            writer.write_record(&[
                "sample_id", "timestamp", "instrument_count",
                "pesticide_index", "confidence", "quality_status"
            ])?;
            
            for sample in &report.samples {
                writer.write_record(&[
                    &sample.sample_id,
                    &sample.timestamp.to_rfc3339(),
                    &sample.instruments.len().to_string(),
                    &format!("{:.4}", sample.pesticide_index),
                    &format!("{:.4}", sample.confidence),
                    &sample.quality_status,
                ])?;
            }
            
            writer.flush()?;
            println!("CSV 报告已生成: {:?}", csv_path);
        }
        "both" => {
            output_report(report, output_path, "json")?;
            output_report(report, output_path, "csv")?;
        }
        _ => {
            return Err(anyhow::anyhow!("不支持的输出格式: {}", format));
        }
    }
    
    Ok(())
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    
    println!("蔬菜农残检测数据处理工具");
    println!("========================");
    
    let input_dir_str = cli.input_dir.to_string_lossy().to_string();
    let output_str = cli.output.to_string_lossy().to_string();
    let rejected_dir_str = cli.rejected_dir.to_string_lossy().to_string();
    
    let normalized_input = normalize_path(&input_dir_str);
    let normalized_output = normalize_path(&output_str);
    let normalized_rejected = normalize_path(&rejected_dir_str);
    
    println!("原始输入目录: {:?}", cli.input_dir);
    println!("标准化输入目录: {:?}", normalized_input);
    println!("原始输出路径: {:?}", cli.output);
    println!("标准化输出路径: {:?}", normalized_output);
    println!("废件文件夹: {:?}", normalized_rejected);
    println!("输出格式: {}", cli.format);
    println!();
    
    if let Err(e) = validate_input_dir(&normalized_input) {
        eprintln!();
        eprintln!("{}", e);
        std::process::exit(1);
    }
    
    if let Err(e) = validate_format(&cli.format) {
        eprintln!();
        eprintln!("{}", e);
        std::process::exit(1);
    }
    
    if let Err(e) = ensure_output_dir(&normalized_output) {
        eprintln!();
        eprintln!("{}", e);
        std::process::exit(1);
    }
    
    println!("正在读取原始数据文件...");
    let raw_data = match collect_all_data(&normalized_input) {
        Ok(data) => data,
        Err(e) => {
            eprintln!();
            eprintln!("错误: 收集原始数据失败");
            eprintln!("详细信息: {}", e);
            std::process::exit(1);
        }
    };
    let total_records = raw_data.len();
    println!("读取到 {} 条原始记录", total_records);
    
    if total_records == 0 {
        println!();
        println!("提示: 未找到任何有效数据");
        println!("请确保输入目录中包含 JSON 或 CSV 格式的检测数据文件。");
        std::process::exit(0);
    }
    
    println!("正在进行异常检测和数据对齐...");
    let (aligned_samples, rejected_data) = match align_and_merge_data(raw_data) {
        Ok((samples, rejected)) => (samples, rejected),
        Err(e) => {
            eprintln!();
            eprintln!("错误: 数据处理失败");
            eprintln!("详细信息: {}", e);
            std::process::exit(1);
        }
    };
    
    if !rejected_data.is_empty() {
        println!();
        println!("⚠️  检测到 {} 条异常数据，正在隔离到废件文件夹...", rejected_data.len());
        if let Err(e) = write_rejected_data(&rejected_data, &normalized_rejected) {
            eprintln!();
            eprintln!("错误: 写入废件数据失败");
            eprintln!("详细信息: {}", e);
            std::process::exit(1);
        }
    }
    
    println!();
    println!("数据处理摘要:");
    println!("  原始记录数: {}", total_records);
    println!("  异常数据: {} 条", rejected_data.len());
    println!("  有效数据: {} 条", total_records - rejected_data.len());
    println!("  时间对齐后样本数: {}", aligned_samples.len());
    
    if aligned_samples.is_empty() {
        println!();
        println!("警告: 所有数据都被判定为异常，没有有效样本可处理");
        if !rejected_data.is_empty() {
            println!("详情请查看废件文件夹: {:?}", normalized_rejected);
        }
        std::process::exit(0);
    }
    
    let instrument_count: std::collections::HashSet<_> = 
        aligned_samples.iter()
            .flat_map(|s| s.instruments.keys())
            .collect();
    
    let report = AuditReport {
        report_id: generate_report_id(),
        generated_at: Utc::now(),
        total_samples: aligned_samples.len(),
        total_instruments: instrument_count.len(),
        samples: aligned_samples,
    };
    
    println!();
    println!("审计报告 ID: {}", report.report_id);
    println!("总样本数: {}", report.total_samples);
    println!("仪器数量: {}", report.total_instruments);
    
    println!("正在生成输出报告...");
    if let Err(e) = output_report(&report, &normalized_output, &cli.format) {
        eprintln!();
        eprintln!("错误: 生成输出报告失败");
        eprintln!("详细信息: {}", e);
        std::process::exit(1);
    }
    
    println!();
    println!("处理完成!");
    
    Ok(())
}
