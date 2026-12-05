use std::env;
use std::fs;
use std::path::PathBuf;

use schemars::schema::RootSchema;
use serde_json::Value;
use typify::{TypeSpace, TypeSpaceSettings};

fn fail(msg: &str) -> ! {
    eprintln!("pilotwave build: {msg}");
    std::process::exit(1);
}

fn pascal_case(s: &str) -> String {
    s.split('_')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let mut chars = p.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect()
}

fn main() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let contracts_dir = env::var("PILOTWAVE_CONTRACTS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest_dir.join("../../../contracts/tasks"));

    if !contracts_dir.is_dir() {
        fail(&format!(
            "contracts dir missing: {}",
            contracts_dir.display()
        ));
    }

    let mut entries: Vec<PathBuf> = fs::read_dir(&contracts_dir)
        .unwrap_or_else(|e| fail(&format!("cannot read contracts dir: {e}")))
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|x| x.to_str()) == Some("json"))
        .collect();
    entries.sort();

    if entries.is_empty() {
        fail(&format!(
            "no *.json in contracts dir: {}",
            contracts_dir.display()
        ));
    }

    println!("cargo:rerun-if-changed={}", contracts_dir.display());
    for p in &entries {
        println!("cargo:rerun-if-changed={}", p.display());
    }

    let mut modules: Vec<String> = Vec::new();
    let mut task_paths: Vec<(String, String, String)> = Vec::new(); // (task_path, stem, variant)

    for path in &entries {
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_else(|| fail("invalid filename"))
            .to_owned();

        let raw = fs::read_to_string(path)
            .unwrap_or_else(|e| fail(&format!("read {}: {e}", path.display())));
        let contract: Value = serde_json::from_str(&raw)
            .unwrap_or_else(|e| fail(&format!("parse {}: {e}", path.display())));

        let task_path = contract
            .get("task_path")
            .and_then(|v| v.as_str())
            .unwrap_or_else(|| fail(&format!("{} missing task_path", path.display())))
            .to_owned();

        let parameters = contract
            .get("parameters")
            .cloned()
            .unwrap_or_else(|| fail(&format!("{} missing parameters", path.display())));

        let params_obj = parameters
            .as_object()
            .unwrap_or_else(|| fail(&format!("{} parameters must be object", path.display())));

        if params_obj.get("type").and_then(|v| v.as_str()) != Some("object") {
            fail(&format!(
                "{} parameters.type must be \"object\"",
                path.display()
            ));
        }
        if params_obj.get("additionalProperties") != Some(&Value::Bool(false)) {
            fail(&format!(
                "{} parameters.additionalProperties must be false",
                path.display()
            ));
        }

        // inject title if missing
        let mut parameters = parameters;
        if !parameters.as_object().unwrap().contains_key("title") {
            let title = format!("{}Kwargs", pascal_case(&stem));
            parameters
                .as_object_mut()
                .unwrap()
                .insert("title".to_owned(), Value::String(title));
        }

        let root_schema: RootSchema = serde_json::from_value(parameters)
            .unwrap_or_else(|e| fail(&format!("{} invalid schema: {e}", path.display())));

        let mut type_space = TypeSpace::new(&TypeSpaceSettings::default());
        type_space
            .add_root_schema(root_schema)
            .unwrap_or_else(|e| fail(&format!("{} add_root_schema: {e}", path.display())));

        let stream = type_space
            .to_stream()
            .unwrap_or_else(|e| fail(&format!("{} to_stream: {e}", path.display())));

        let code = stream.to_string();
        let file = syn::parse_file(&code)
            .unwrap_or_else(|e| fail(&format!("{} parse generated: {e}", path.display())));
        let formatted = prettyplease::unparse(&file);

        let module = format!(
            "#[allow(clippy::derivable_impls)]\npub mod {} {{\n{}\n}}\n",
            stem, formatted
        );
        modules.push(module);

        let variant = pascal_case(&stem);
        task_paths.push((task_path, stem, variant));
    }

    // Build Task enum variants
    let mut variants = String::new();
    for (_tp, stem, variant) in &task_paths {
        variants.push_str(&format!("    {}({}::{}Kwargs),\n", variant, stem, variant));
    }

    // Build match arms
    let mut arms = String::new();
    for (tp, stem, variant) in &task_paths {
        arms.push_str(&format!(
            "            {:?} => {{\n                let kw: {}::{}Kwargs = serde_json::from_value(kwargs.clone())\n                    .map_err(|e| PayloadError {{ code: \"pilotwave_worker.schema_error\", detail: e.to_string() }})?;\n                Ok(Task::{}(kw))\n            }}\n",
            tp, stem, variant, variant
        ));
    }

    let generated = format!(
        r#"// Auto-generated by build.rs. Do not edit.

{}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadError {{
    pub code: &'static str,
    pub detail: String,
}}

#[derive(Debug, Clone)]
pub enum Task {{
{}
}}

impl Task {{
    pub fn parse(task_path: &str, args_kwargs: &str) -> Result<Self, PayloadError> {{
        let root: serde_json::Value = serde_json::from_str(args_kwargs)
            .map_err(|e| PayloadError {{ code: "pilotwave_worker.schema_error", detail: e.to_string() }})?;
        let mut root = root;
        if let Some(obj) = root.as_object_mut() {{
            obj.remove("schema");
        }}
        let kwargs_val = root.get("kwargs").cloned()
            .ok_or_else(|| PayloadError {{ code: "pilotwave_worker.schema_error", detail: "missing kwargs".to_owned() }})?;
        if !kwargs_val.is_object() {{
            return Err(PayloadError {{ code: "pilotwave_worker.schema_error", detail: "kwargs must be an object".to_owned() }});
        }}
        let mut kwargs = kwargs_val;
        if let Some(obj) = kwargs.as_object_mut() {{
            obj.remove("schema");
        }}
        let args = root.get("args")
            .ok_or_else(|| PayloadError {{ code: "pilotwave_worker.schema_error", detail: "missing args".to_owned() }})?;
        if !args.is_array() || !args.as_array().unwrap().is_empty() {{
            return Err(PayloadError {{ code: "pilotwave_worker.schema_error", detail: "args must be an empty array".to_owned() }});
        }}
        match task_path {{
{}
            _ => Err(PayloadError {{ code: "pilotwave_worker.unknown_task", detail: format!("unknown task_path: {{}}", task_path) }}),
        }}
    }}
}}
"#,
        modules.join("\n"),
        variants,
        arms
    );

    let out_dir = PathBuf::from(env::var("OUT_DIR").unwrap());
    fs::write(out_dir.join("generated.rs"), generated).unwrap();
}
