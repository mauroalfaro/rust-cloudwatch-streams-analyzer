use anyhow::{anyhow, Result};
use clap::{Parser, Subcommand, ValueEnum};
use chrono::{DateTime, Duration, Local, TimeZone, Utc};
use indicatif::{ProgressBar, ProgressStyle};
use serde_json::json;
use std::{str::FromStr, time::Duration as StdDuration};
use tokio::time::sleep;

#[derive(Parser)]
#[command(name = "rust-cloudwatch-streams-analyzer")]
#[command(about = "Fetch, tail, and query AWS CloudWatch Logs", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
    #[arg(long)]
    region: Option<String>,
    #[arg(long)]
    profile: Option<String>,
    #[arg(long, value_enum, default_value_t = Format::Text)]
    format: Format,
    #[arg(long, default_value_t = false)]
    quiet: bool,
}

#[derive(Copy, Clone, PartialEq, Eq, PartialOrd, Ord, ValueEnum)]
enum Format { Text, Json }

#[derive(Subcommand)]
enum Commands {
    Fetch { #[arg(long)] group: String, #[arg(long)] stream: Vec<String>, #[arg(long)] start: Option<String>, #[arg(long)] end: Option<String>, #[arg(long)] filter: Option<String>, #[arg(long, default_value_t=10000)] limit: i32, #[arg(long, default_value_t = false)] json: bool },
    Tail { #[arg(long)] group: String, #[arg(long)] stream: Vec<String>, #[arg(long)] filter: Option<String>, #[arg(long, default_value_t = false)] json: bool },
    Insights { #[arg(long)] group: Vec<String>, #[arg(long)] query: String, #[arg(long)] start: Option<String>, #[arg(long)] end: Option<String>, #[arg(long, default_value_t = false)] json: bool },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let mut loader = aws_config::from_env();
    if let Some(p) = &cli.profile { loader = loader.profile_name(p); }
    if let Some(r) = &cli.region { loader = loader.region(aws_types::region::Region::new(r.clone())); }
    let cfg = loader.load().await;
    let client = aws_sdk_cloudwatchlogs::Client::new(&cfg);
    match cli.command {
        Commands::Fetch { group, stream, start, end, filter, limit, json } => {
            let jsonl = matches!(cli.format, Format::Json) || json;
            fetch(&client, &group, &stream, start.as_deref(), end.as_deref(), filter.as_deref(), limit, jsonl, cli.quiet).await?
        }
        Commands::Tail { group, stream, filter, json } => {
            let jsonl = matches!(cli.format, Format::Json) || json;
            tail(&client, &group, &stream, filter.as_deref(), jsonl).await?
        }
        Commands::Insights { group, query, start, end, json } => {
            let jsonl = matches!(cli.format, Format::Json) || json;
            insights(&client, &group, &query, start.as_deref(), end.as_deref(), jsonl).await?
        }
    }
    Ok(())
}

async fn fetch(client: &aws_sdk_cloudwatchlogs::Client, group: &str, streams: &[String], start: Option<&str>, end: Option<&str>, filter: Option<&str>, limit: i32, jsonl: bool, quiet: bool) -> Result<()> {
    let (start_ms, end_ms) = compute_time_bounds(start, end)?;
    let pb = if quiet { None } else {
        let pb = ProgressBar::new_spinner();
        pb.set_style(ProgressStyle::with_template("{spinner:.green} {msg}").unwrap());
        pb.enable_steady_tick(100);
        pb.set_message("fetching");
        Some(pb)
    };
    let mut req = client.filter_log_events().log_group_name(group).limit(limit);
    if let Some(s) = start_ms { req = req.start_time(s); }
    if let Some(e) = end_ms { req = req.end_time(e); }
    if !streams.is_empty() { req = req.set_log_stream_names(Some(streams.to_vec())); }
    if let Some(f) = filter { req = req.filter_pattern(f); }
    let mut next = None;
    loop {
        let mut call = req.clone();
        if let Some(t) = next.take() { call = call.next_token(t); }
        let out = call.send().await?;
        if let Some(events) = out.events() { for ev in events { print_event(ev, jsonl); } }
        next = out.next_token().map(|s| s.to_string());
        if next.is_none() { break; }
    }
    if let Some(pb) = pb { pb.finish_and_clear(); }
    Ok(())
}

async fn tail(client: &aws_sdk_cloudwatchlogs::Client, group: &str, streams: &[String], filter: Option<&str>, jsonl: bool) -> Result<()> {
    let mut start_ms = Some((Utc::now() - Duration::seconds(10)).timestamp_millis());
    let mut seen: std::collections::BTreeSet<(String, i64)> = Default::default();
    loop {
        let mut req = client.filter_log_events().log_group_name(group).limit(10000);
        if let Some(s) = start_ms { req = req.start_time(s); }
        if !streams.is_empty() { req = req.set_log_stream_names(Some(streams.to_vec())); }
        if let Some(f) = filter { req = req.filter_pattern(f); }
        let out = req.send().await?;
        if let Some(events) = out.events() { for ev in events { let id = (ev.log_stream_name().unwrap_or("").to_string(), ev.timestamp().unwrap_or_default()); if seen.insert(id) { print_event(ev, jsonl); } } }
        start_ms = Some(Utc::now().timestamp_millis());
        sleep(StdDuration::from_millis(1500)).await;
    }
}

async fn insights(client: &aws_sdk_cloudwatchlogs::Client, groups: &[String], query: &str, start: Option<&str>, end: Option<&str>, jsonl: bool) -> Result<()> {
    let (start_ms, end_ms) = compute_time_bounds(start, end)?;
    let start_ms = start_ms.ok_or_else(|| anyhow!("start required"))?;
    let end_ms = end_ms.unwrap_or_else(|| Utc::now().timestamp_millis());
    let mut req = client.start_query().query_string(query).start_time(start_ms / 1000).end_time(end_ms / 1000);
    for g in groups { req = req.log_group_name(g); }
    let out = req.send().await?;
    let id = out.query_id().ok_or_else(|| anyhow!("no query id"))?.to_string();
    loop {
        let res = client.get_query_results().query_id(&id).send().await?;
        let status = res.status().map(|s| s.as_str().to_string()).unwrap_or_default();
        if let Some(rows) = res.results() {
            for r in rows { let mut obj = serde_json::Map::new(); for f in r { if let (Some(k), Some(v)) = (f.field(), f.value()) { obj.insert(k.to_string(), json!(v)); } } println!("{}", serde_json::Value::Object(obj)); }
        }
        if status == "Complete" || status == "Cancelled" || status == "Failed" { break; }
        sleep(StdDuration::from_millis(1000)).await;
    }
    Ok(())
}

fn print_event(ev: &aws_sdk_cloudwatchlogs::types::OutputLogEvent, jsonl: bool) {
    let ts = ev.timestamp().unwrap_or_default();
    let msg = ev.message().unwrap_or("");
    let stream = ev.log_stream_name().unwrap_or("");
    if jsonl { println!("{}", json!({"timestamp": ts, "stream": stream, "message": msg})); } else { println!("{}\t{}\t{}", ts, stream, msg.replace('\n', " ")); }
}

fn compute_time_bounds(start: Option<&str>, end: Option<&str>) -> Result<(Option<i64>, Option<i64>)> {
    let s = match start { Some(v) => Some(parse_time(v)?), None => None };
    let e = match end { Some(v) => Some(parse_time(v)?), None => None };
    Ok((s, e))
}

fn parse_time(s: &str) -> Result<i64> {
    if s.starts_with('-') { return Ok((Utc::now() + parse_rel(s)?).timestamp_millis()); }
    if let Ok(dt) = DateTime::parse_from_rfc3339(s) { return Ok(dt.with_timezone(&Utc).timestamp_millis()); }
    if let Ok(ms) = i64::from_str(s) { return Ok(ms); }
    Err(anyhow!("invalid time: {}", s))
}

fn parse_rel(s: &str) -> Result<Duration> {
    let sign = -1i64;
    let body = &s[1..];
    let (num, unit) = split_num_unit(body)?;
    let n = i64::from_str(num)? * sign;
    let d = match unit { "s" => Duration::seconds(n), "m" => Duration::minutes(n), "h" => Duration::hours(n), "d" => Duration::days(n), _ => return Err(anyhow!("invalid unit")) };
    Ok(d)
}

fn split_num_unit(s: &str) -> Result<(&str, &str)> {
    let i = s.find(|c: char| !c.is_ascii_digit()).ok_or_else(|| anyhow!("missing unit"))?;
    Ok((&s[..i], &s[i..]))
}
