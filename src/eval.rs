use std::collections::{BTreeMap, HashMap};
use reqwest::Client;
use serde_json::{json, Map, Value};
use crate::extract::{extract, Answer, Modes};
use crate::llm_api::LlmClient;
use crate::paperless::{default_field_body, get_all, get_document, get_document_ids, Library};
use crate::{config, Field};

const USAGE: &str = "usage: doclytics eval [--query <paperless query>] [--runs N] [--limit N] [--out report.json]";

#[derive(Debug, PartialEq)]
struct Args {
    query: Option<String>,
    runs: usize,
    limit: usize,
    out: Option<String>,
}

fn parse_args(args: &[String]) -> Result<Args, String> {
    let mut parsed = Args { query: None, runs: 3, limit: 10, out: None };
    let mut args = args.iter();
    while let Some(flag) = args.next() {
        let value = args.next().ok_or_else(|| format!("{} needs a value\n{}", flag, USAGE))?;
        let number = || value.parse().ok().filter(|n| *n > 0).ok_or_else(|| format!("{} must be a number above 0, got {:?}\n{}", flag, value, USAGE));
        match flag.as_str() {
            "--query" => parsed.query = Some(value.clone()),
            "--runs" => parsed.runs = number()?,
            "--limit" => parsed.limit = number()?,
            "--out" => parsed.out = Some(value.clone()),
            _ => return Err(format!("unknown flag {}\n{}", flag, USAGE)),
        }
    }
    Ok(parsed)
}

/// One answer as readable values; None where the model gave none.
fn readable(answer: &Answer, fields: &[&Field]) -> Map<String, Value> {
    let mut tags = answer.tags.clone();
    tags.sort();
    let mut values = Map::from_iter([
        ("title".to_string(), json!(answer.title)),
        ("tags".to_string(), if tags.is_empty() { Value::Null } else { json!(tags.join(" | ")) }),
        ("document_type".to_string(), json!(answer.document_type)),
        ("correspondent".to_string(), json!(answer.correspondent)),
    ]);
    for field in fields {
        let stored = answer.custom_fields.iter().find(|(id, _)| *id == field.id).map(|(_, v)| v);
        let label = stored.and_then(|v| field.options().into_iter().find(|(_, o)| o == v)).map(|(label, _)| json!(label));
        values.insert(format!("custom_fields.{}", field.name), label.or_else(|| stored.cloned()).unwrap_or_default());
    }
    values
}

/// Share of runs that gave the most common answer, and share of runs that gave one at all.
fn stability(answers: &[&Value]) -> (f64, f64) {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for answer in answers {
        *counts.entry(answer.to_string()).or_default() += 1;
    }
    let runs = answers.len().max(1) as f64;
    (counts.values().max().copied().unwrap_or(0) as f64 / runs, answers.iter().filter(|a| !a.is_null()).count() as f64 / runs)
}

/// Runs the normal extraction several times per document and reports how stable it is. Reads only: nothing is created or changed in paperless.
pub async fn run(args: &[String], client: &Client, llm: &LlmClient, model: &str, base_url: &str) -> Result<(), Box<dyn std::error::Error>> {
    let args = parse_args(args)?;
    let modes = Modes::from_vars(config::var)?;
    let mut library = Library::load(client, base_url, get_all(client, base_url, "custom_fields").await?, &modes).await?;
    // Stand-ins for the fields a normal run would create first.
    for (i, field) in modes.missing_fields(&library).into_iter().enumerate() {
        let mut body = default_field_body(field);
        body["id"] = json!(u32::MAX - i as u32);
        for (n, option) in body["extra_data"]["select_options"].as_array_mut().into_iter().flatten().enumerate() {
            option["id"] = json!(n.to_string());
        }
        library.fields.push(serde_json::from_value(body)?);
    }
    let fields: Vec<&Field> = modes.custom_fields(&library).collect();

    let mut ids = get_document_ids(client, base_url, args.query.as_deref(), false).await.map_err(|e| e.to_string())?;
    if ids.len() > args.limit {
        // Spread over the whole library, the same documents every time.
        ids = (0..args.limit).map(|i| ids[i * ids.len() / args.limit]).collect();
    }
    let mut documents = Vec::new();
    let (mut calls, mut valid, mut seconds) = (0, 0, 0.0);
    let mut scores: BTreeMap<String, Vec<(f64, f64)>> = BTreeMap::new();
    for id in &ids {
        let document = get_document(client, base_url, *id).await.map_err(|e| e.to_string())?;
        let mut runs = Vec::new();
        for _ in 0..args.runs {
            let start = std::time::Instant::now();
            let answer = extract(llm, model, &modes, &library, &document).await;
            seconds += start.elapsed().as_secs_f64();
            calls += 1;
            match answer {
                Ok(answer) => {
                    valid += 1;
                    runs.push(readable(&answer, &fields));
                }
                Err(e) => {
                    slog_scope::warn!("Document {}: no valid answer: {}", id, e);
                    runs.push(readable(&Answer::default(), &fields));
                }
            }
        }
        for key in runs[0].keys() {
            scores.entry(key.clone()).or_default().push(stability(&runs.iter().map(|r| &r[key]).collect::<Vec<_>>()));
        }
        documents.push(json!({"id": id, "content": document.content, "answers": runs}));
    }
    if ids.is_empty() {
        return Err("no document matches the query".into());
    }

    let average = |values: &[(f64, f64)], pick: fn(&(f64, f64)) -> f64| 100.0 * values.iter().map(pick).sum::<f64>() / values.len() as f64;
    let valid = 100.0 * valid as f64 / calls as f64;
    let seconds = seconds / calls as f64;
    println!("{}: {} documents x {} runs, {:.1}% valid answers, {:.1} s per call", model, ids.len(), args.runs, valid, seconds);
    println!("{:<32} {:>9} {:>9}", "field", "agreement", "answered");
    for (name, values) in &scores {
        println!("{:<32} {:>8.1}% {:>8.1}%", name, average(values, |v| v.0), average(values, |v| v.1));
    }
    if let Some(out) = args.out {
        let fields: Map<String, Value> = scores.iter().map(|(name, v)| (name.clone(), json!({"agreement": average(v, |v| v.0), "answered": average(v, |v| v.1)}))).collect();
        let report = json!({"model": model, "runs": args.runs, "valid": valid, "seconds_per_call": seconds, "fields": fields, "documents": documents});
        std::fs::write(&out, serde_json::to_string_pretty(&report)?).map_err(|e| format!("cannot write {}: {}", out, e))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stability_counts_the_most_common_answer() {
        assert_eq!(stability(&[&json!("a"), &json!("a"), &json!("b"), &Value::Null]), (0.5, 0.75));
        assert_eq!(stability(&[&Value::Null, &Value::Null]), (1.0, 0.0));
    }

    #[test]
    fn flags_are_checked() {
        let parse = |a: &[&str]| parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());
        assert_eq!(parse(&["--runs", "5", "--query", "tag:eval"]), Ok(Args { query: Some("tag:eval".into()), runs: 5, limit: 10, out: None }));
        assert!(parse(&["--runs", "0"]).is_err() && parse(&["--runs"]).is_err() && parse(&["--x", "1"]).is_err());
    }
}
