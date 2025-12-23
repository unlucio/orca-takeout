use serde_json::{json, Value};
use std::{
    collections::{BTreeSet, HashSet},
    fs,
    io::Read,
    path::{Path, PathBuf},
};

use std::io::Write;
use zip::write::FileOptions;

fn normalize_paths(input: &str) -> (PathBuf, PathBuf) {
    let mut p = PathBuf::from(input);

    if let Some(name) = p.file_name().and_then(|s| s.to_str()) {
        if matches!(name, "filament" | "process" | "machine") {
            p.pop();
        }
    }

    if p.file_name().and_then(|s| s.to_str()) == Some("user") {
        let config_root = p.parent().unwrap_or(Path::new(&p)).to_path_buf();
        let profile_root = p.join("default");
        return (config_root, profile_root);
    }

    if let Some(parent) = p.parent() {
        if parent.file_name().and_then(|s| s.to_str()) == Some("user") {
            let config_root = parent.parent().unwrap_or(parent).to_path_buf();
            let profile_root = p.clone();
            return (config_root, profile_root);
        }
    }

    let config_root = p.clone();
    let profile_root = config_root.join("user").join("default");
    (config_root, profile_root)
}

fn load_json(path: &Path) -> Result<Value, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("open {:?}: {}", path, e))?;
    let mut s = String::new();
    f.read_to_string(&mut s)
        .map_err(|e| format!("read {:?}: {}", path, e))?;
    serde_json::from_str(&s).map_err(|e| format!("json {:?}: {}", path, e))
}

fn try_file(dir: &Path, name: &str) -> Option<PathBuf> {
    let fname = if name.ends_with(".json") {
        name.to_string()
    } else {
        format!("{name}.json")
    };
    let cand = dir.join(fname);
    cand.is_file().then_some(cand)
}

fn search_recursive(dir: &Path, name: &str) -> Option<PathBuf> {
    let fname = if name.ends_with(".json") {
        name.to_string()
    } else {
        format!("{name}.json")
    };

    let cand = dir.join(&fname);
    if cand.is_file() {
        return Some(cand);
    }

    if let Ok(entries) = fs::read_dir(dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_dir() {
                if let Some(found) = search_recursive(&p, name) {
                    return Some(found);
                }
            }
        }
    }
    None
}

fn user_dirs_for_kind(config_root: &Path, kind: &str) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let user_root = config_root.join("user");
    if let Ok(entries) = fs::read_dir(user_root) {
        for e in entries.flatten() {
            let p = e.path().join(kind);
            if p.is_dir() {
                out.push(p);
            }
        }
    }
    out
}

fn system_root(config_root: &Path) -> PathBuf {
    config_root.join("system")
}

fn find_profile_file(config_root: &Path, kind: &str, name: &str) -> Option<PathBuf> {
    for d in user_dirs_for_kind(config_root, kind) {
        if let Some(p) = try_file(&d, name) {
            return Some(p);
        }
    }

    let sys_root = system_root(config_root);
    if sys_root.is_dir() {
        return search_recursive(&sys_root, name);
    }

    None
}

fn deep_merge(into: &mut Value, from: &Value) {
    match (into, from) {
        (Value::Object(into_map), Value::Object(from_map)) => {
            for (k, v) in from_map {
                match into_map.get_mut(k) {
                    Some(existing) => deep_merge(existing, v),
                    None => {
                        into_map.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (into_any, from_any) => {
            *into_any = from_any.clone();
        }
    }
}

// --- Portable sanitizing (export-only) ---

fn key_is_printer_tie(key: &str) -> bool {
    let k = key.to_ascii_lowercase();
    k.contains("printer")
        || k.contains("machine")
        || k.contains("nozzle")
        || k.contains("bed_type")
        || k == "compatible_printers"
        || k == "compatible_machines"
        || k == "printer_model"
        || k == "printer_variant"
        || k == "printer_preset"
        || k == "machine_preset"
        || k == "machine_model"
}

fn sanitize_portable(v: &mut Value) {
    match v {
        Value::Object(map) => {
            let keys: Vec<String> = map.keys().cloned().collect();
            for k in keys {
                if k == "inherits" {
                    map.remove(&k);
                    continue;
                }

                if key_is_printer_tie(&k) {
                    if k.eq_ignore_ascii_case("compatible_printers")
                        || k.eq_ignore_ascii_case("compatible_machines")
                    {
                        map.insert(k, Value::Array(vec![Value::String("All".into())]));
                    } else {
                        map.remove(&k);
                    }
                    continue;
                }

                if let Some(child) = map.get_mut(&k) {
                    sanitize_portable(child);
                }
            }
        }
        Value::Array(arr) => {
            for item in arr {
                sanitize_portable(item);
            }
        }
        Value::String(s) => {
            if let Some(at) = s.find('@') {
                let left = s[..at].trim_end().to_string();
                if !left.is_empty() && at > 0 && s[at..].len() < 80 {
                    *s = left;
                }
            }
        }
        _ => {}
    }
}

// --- Sidecar .info support (read/copy when needed) ---

fn source_json_path_for_start(orca_dir: &str, kind: &str, start: &str) -> Result<PathBuf, String> {
    let (config_root, _profile_root) = normalize_paths(orca_dir);
    find_profile_file(&config_root, kind, start)
        .ok_or_else(|| format!("profile not found for '{}' ({})", start, kind))
}

fn copy_sidecar_info_if_exists(source_json: &Path, output_json_path: &str) -> Result<(), String> {
    let Some(stem) = source_json.file_stem().and_then(|s| s.to_str()) else {
        return Ok(());
    };

    let source_info = source_json.with_file_name(format!("{stem}.info"));
    if !source_info.is_file() {
        return Ok(());
    }

    let out_path = PathBuf::from(output_json_path);
    let out_stem = out_path.file_stem().and_then(|s| s.to_str()).unwrap_or("profile");
    let out_info = out_path.with_file_name(format!("{out_stem}.info"));

    fs::copy(&source_info, &out_info)
        .map_err(|e| format!("copy info {:?} -> {:?}: {}", source_info, out_info, e))?;
    Ok(())
}

fn read_sidecar_info_if_exists(source_json: &Path) -> Option<Vec<u8>> {
    let stem = source_json.file_stem().and_then(|s| s.to_str())?;
    let source_info = source_json.with_file_name(format!("{stem}.info"));
    if !source_info.is_file() {
        return None;
    }
    fs::read(source_info).ok()
}

// --- Native export helpers (exact file copy) ---

fn export_native_json_and_info(source_json: &Path, output_json_path: &str) -> Result<String, String> {
    fs::copy(source_json, output_json_path)
        .map_err(|e| format!("copy json {:?} -> {}: {}", source_json, output_json_path, e))?;
    // ✅ Native keeps .info (helps Orca import)
    copy_sidecar_info_if_exists(source_json, output_json_path)?;
    Ok(output_json_path.to_string())
}

// Returns bottom→top chain
fn resolve_chain(
    config_root: &Path,
    kind: &str,
    start_name: &str,
) -> Result<Vec<(String, Value)>, String> {
    let mut chain = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = start_name.to_string();

    loop {
        if !seen.insert(cursor.clone()) {
            return Err(format!("cycle detected at '{}'", cursor));
        }

        let path = find_profile_file(config_root, kind, &cursor)
            .ok_or_else(|| format!("profile not found for '{}'", cursor))?;

        let obj = load_json(&path)?;

        let chain_name = obj
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(&cursor)
            .to_string();

        chain.push((chain_name.clone(), obj.clone()));

        if let Some(inh) = obj.get("inherits").and_then(Value::as_str) {
            cursor = inh.to_string();
        } else {
            break;
        }
    }

    chain.reverse();
    Ok(chain)
}

fn build_final(chain: &[(String, Value)], final_name: &str) -> Value {
    let mut acc = json!({});
    for (_, obj) in chain {
        deep_merge(&mut acc, obj);
    }

    if let Value::Object(ref mut map) = acc {
        map.remove("inherits");
        map.insert("name".into(), Value::String(final_name.to_string()));
    }

    acc
}

fn list_profiles_in_dir(dir: &Path) -> Result<Vec<String>, String> {
    let mut names: BTreeSet<String> = BTreeSet::new();
    let Ok(read) = fs::read_dir(dir) else {
        return Ok(Vec::new());
    };

    for e in read.flatten() {
        let p = e.path();
        if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("json") {
            let name = load_json(&p)
                .ok()
                .and_then(|v| v.get("name").and_then(|s| s.as_str()).map(|s| s.to_string()))
                .or_else(|| p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_string()));

            if let Some(n) = name {
                names.insert(n);
            }
        }
    }

    Ok(names.into_iter().collect())
}

#[tauri::command]
fn greet(name: &str) -> String {
    format!("Hello, {name}!")
}

#[tauri::command]
fn list_user_filament_profiles(orca_dir: String) -> Result<Vec<String>, String> {
    let (config_root, profile_root) = normalize_paths(&orca_dir);
    let dir = profile_root.join("filament");
    if !dir.is_dir() {
        let mut all = BTreeSet::new();
        for d in user_dirs_for_kind(&config_root, "filament") {
            for n in list_profiles_in_dir(&d)? {
                all.insert(n);
            }
        }
        return Ok(all.into_iter().collect());
    }
    list_profiles_in_dir(&dir)
}

#[tauri::command]
fn list_user_process_profiles(orca_dir: String) -> Result<Vec<String>, String> {
    let (config_root, profile_root) = normalize_paths(&orca_dir);
    let dir = profile_root.join("process");
    if !dir.is_dir() {
        let mut all = BTreeSet::new();
        for d in user_dirs_for_kind(&config_root, "process") {
            for n in list_profiles_in_dir(&d)? {
                all.insert(n);
            }
        }
        return Ok(all.into_iter().collect());
    }
    list_profiles_in_dir(&dir)
}

#[tauri::command]
fn list_user_machine_profiles(orca_dir: String) -> Result<Vec<String>, String> {
    let (config_root, profile_root) = normalize_paths(&orca_dir);
    let dir = profile_root.join("machine");
    if !dir.is_dir() {
        let mut all = BTreeSet::new();
        for d in user_dirs_for_kind(&config_root, "machine") {
            for n in list_profiles_in_dir(&d)? {
                all.insert(n);
            }
        }
        return Ok(all.into_iter().collect());
    }
    list_profiles_in_dir(&dir)
}

#[tauri::command]
fn open_folder(path: String) -> Result<(), String> {
    tauri_plugin_opener::open_path(path, None::<&str>).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_to_folder(
    mode: String,
    start: String,
    target_dir: String,
    filename: String,
    orca_dir: String,
    portable: bool,
    style: String, // "native" | "flattened"
) -> Result<String, String> {
    let out_path = PathBuf::from(target_dir).join(filename);

    match mode.as_str() {
        "filament" => export_filament_profile(
            start,
            out_path.to_string_lossy().to_string(),
            orca_dir,
            portable,
            style,
        ),
        "process" => export_process_profile(
            start,
            out_path.to_string_lossy().to_string(),
            orca_dir,
            portable,
            style,
        ),
        "printer" => export_machine_profile(
            start,
            out_path.to_string_lossy().to_string(),
            orca_dir,
            false,
            style,
        ),
        _ => Err("Unknown export mode".into()),
    }
}

#[tauri::command]
fn build_filament_profile(start: String, orca_dir: String, portable: bool) -> Result<String, String> {
    let (config_root, _profile_root) = normalize_paths(&orca_dir);
    let chain = resolve_chain(&config_root, "filament", &start)?;
    let final_name = chain
        .last()
        .map(|(n, o)| o.get("name").and_then(Value::as_str).unwrap_or(n))
        .unwrap_or(&start);

    let mut final_json = build_final(&chain, final_name);
    if portable {
        sanitize_portable(&mut final_json);
    }

    serde_json::to_string_pretty(&final_json).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_filament_profile(
    start: String,
    output_path: String,
    orca_dir: String,
    portable: bool,
    style: String, // "native" | "flattened"
) -> Result<String, String> {
    let source_json = source_json_path_for_start(&orca_dir, "filament", &start)?;

    if style == "native" {
        return export_native_json_and_info(&source_json, &output_path);
    }

    // Flattened: write merged JSON, but ✅ no .info (smaller; .info isn't useful outside Orca-native)
    let s = build_filament_profile(start.clone(), orca_dir, portable)?;
    fs::write(&output_path, s.as_bytes()).map_err(|e| format!("write {}: {}", output_path, e))?;
    Ok(output_path)
}

#[tauri::command]
fn build_process_profile(start: String, orca_dir: String, portable: bool) -> Result<String, String> {
    let (config_root, _profile_root) = normalize_paths(&orca_dir);
    let chain = resolve_chain(&config_root, "process", &start)?;
    let final_name = chain
        .last()
        .map(|(n, o)| o.get("name").and_then(Value::as_str).unwrap_or(n))
        .unwrap_or(&start);

    let mut final_json = build_final(&chain, final_name);
    if portable {
        sanitize_portable(&mut final_json);
    }

    serde_json::to_string_pretty(&final_json).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_process_profile(
    start: String,
    output_path: String,
    orca_dir: String,
    portable: bool,
    style: String, // "native" | "flattened"
) -> Result<String, String> {
    let source_json = source_json_path_for_start(&orca_dir, "process", &start)?;

    if style == "native" {
        return export_native_json_and_info(&source_json, &output_path);
    }

    let s = build_process_profile(start.clone(), orca_dir, portable)?;
    fs::write(&output_path, s.as_bytes()).map_err(|e| format!("write {}: {}", output_path, e))?;
    Ok(output_path)
}

#[tauri::command]
fn build_machine_profile(start: String, orca_dir: String, _portable: bool) -> Result<String, String> {
    let (config_root, _profile_root) = normalize_paths(&orca_dir);
    let chain = resolve_chain(&config_root, "machine", &start)?;
    let final_name = chain
        .last()
        .map(|(n, o)| o.get("name").and_then(Value::as_str).unwrap_or(n))
        .unwrap_or(&start);

    let final_json = build_final(&chain, final_name);
    serde_json::to_string_pretty(&final_json).map_err(|e| e.to_string())
}

#[tauri::command]
fn export_machine_profile(
    start: String,
    output_path: String,
    orca_dir: String,
    _portable: bool,
    style: String, // "native" | "flattened"
) -> Result<String, String> {
    let source_json = source_json_path_for_start(&orca_dir, "machine", &start)?;

    if style == "native" {
        return export_native_json_and_info(&source_json, &output_path);
    }

    let s = build_machine_profile(start.clone(), orca_dir, false)?;
    fs::write(&output_path, s.as_bytes()).map_err(|e| format!("write {}: {}", output_path, e))?;
    Ok(output_path)
}

#[tauri::command]
fn export_zip(
    mode: String,
    starts: Vec<String>,
    output_path: String,
    orca_dir: String,
    portable: bool,
    style: String, // "native" | "flattened"
) -> Result<String, String> {
    if starts.is_empty() {
        return Err("No profiles selected for ZIP export.".into());
    }

    let file = fs::File::create(&output_path).map_err(|e| format!("create zip: {}", e))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = FileOptions::default().compression_method(zip::CompressionMethod::Deflated);

    let (zip_dir, source_kind, allow_portable) = match mode.as_str() {
        "filament" => ("filament", "filament", true),
        "process" => ("process", "process", true),
        "printer" => ("machine", "machine", false),
        _ => return Err("unknown mode".into()),
    };

    zip.add_directory(format!("{zip_dir}/"), options)
        .map_err(|e| format!("zip add dir: {}", e))?;

    for name in starts {
        let source_json = source_json_path_for_start(&orca_dir, source_kind, &name)?;

        let safe = name
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
            .collect::<String>();

        let json_bytes: Vec<u8> = if style == "native" {
            fs::read(&source_json).map_err(|e| format!("read source json {:?}: {}", source_json, e))?
        } else {
            let json_string = match source_kind {
                "filament" => build_filament_profile(name.clone(), orca_dir.clone(), portable && allow_portable)?,
                "process" => build_process_profile(name.clone(), orca_dir.clone(), portable && allow_portable)?,
                "machine" => build_machine_profile(name.clone(), orca_dir.clone(), false)?,
                _ => return Err("bad kind".into()),
            };
            json_string.into_bytes()
        };

        let json_entry = format!("{zip_dir}/{}.json", safe);
        zip.start_file(json_entry, options)
            .map_err(|e| format!("zip start json: {}", e))?;
        zip.write_all(&json_bytes)
            .map_err(|e| format!("zip write json: {}", e))?;

        // ✅ Only include .info in native ZIP
        if style == "native" {
            if let Some(info_bytes) = read_sidecar_info_if_exists(&source_json) {
                let info_entry = format!("{zip_dir}/{}.info", safe);
                zip.start_file(info_entry, options)
                    .map_err(|e| format!("zip start info: {}", e))?;
                zip.write_all(&info_bytes)
                    .map_err(|e| format!("zip write info: {}", e))?;
            }
        }
    }

    zip.finish().map_err(|e| format!("zip finish: {}", e))?;
    Ok(output_path)
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .invoke_handler(tauri::generate_handler![
            greet,
            list_user_filament_profiles,
            list_user_process_profiles,
            list_user_machine_profiles,
            build_filament_profile,
            export_filament_profile,
            build_process_profile,
            export_process_profile,
            build_machine_profile,
            export_machine_profile,
            open_folder,
            export_to_folder,
            export_zip
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
