#[path = "../examples/contract_cases.rs"]
mod contract_cases;

use serde_json::Value;

#[test]
fn only_active_schemas_are_present() -> std::io::Result<()> {
    let mut names = std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/schemas"))?
        .map(|entry| entry.map(|file| file.file_name()))
        .collect::<Result<Vec<_>, _>>()?;
    names.sort();
    assert_eq!(names, ["request-v10.schema.json", "result-v10.schema.json"]);
    Ok(())
}

#[test]
fn actual_dtos_match_independent_schema() -> Result<(), Box<dyn std::error::Error>> {
    let cases = contract_cases::cases()?;
    assert_eq!(cases.len(), 38);
    let schema: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))?;
    let validator = jsonschema::validator_for(&schema)?;
    for mut case in cases {
        assert!(validator.is_valid(&case), "active schema rejected {case}");
        assert_eq!(case["schema_version"], 10);
        case["schema_version"] = 9.into();
        assert!(!validator.is_valid(&case));
        case["schema_version"] = 8.into();
        assert!(!validator.is_valid(&case));
        case.as_object_mut()
            .ok_or("not an object")?
            .remove("schema_version");
        assert!(!validator.is_valid(&case));
    }
    Ok(())
}

#[test]
fn active_validator_detects_closed_object_growth() -> Result<(), Box<dyn std::error::Error>> {
    let schema: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))?;
    let validator = jsonschema::validator_for(&schema)?;
    let mut version = contract_cases::cases()?
        .into_iter()
        .find(|case| case["operation"] == "version" && case["ok"] == true)
        .ok_or("missing successful version case")?;
    assert!(validator.is_valid(&version));
    let mut previous = version.clone();
    previous["data"]["schema_version"] = 9.into();
    assert!(!validator.is_valid(&previous));
    version["data"]
        .as_object_mut()
        .ok_or("version data is not an object")?
        .insert("future_required_field".to_string(), true.into());
    assert!(
        !validator.is_valid(&version),
        "a v10 closed-object addition must bump the schema generation"
    );
    Ok(())
}

#[test]
fn active_fixtures_and_cases_cover_every_schema_operation() -> Result<(), Box<dyn std::error::Error>>
{
    let schema: Value = serde_json::from_str(include_str!("../schemas/result-v10.schema.json"))?;
    let validator = jsonschema::validator_for(&schema)?;

    let mut covered: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for case in contract_cases::cases()? {
        if let Some(op) = case["operation"].as_str() {
            covered.insert(op.to_string());
        }
    }

    let fixtures: Vec<Value> =
        serde_json::from_str(include_str!("fixtures/result-v10-valid.json"))?;
    for fixture in &fixtures {
        let name = fixture["name"].as_str().unwrap_or("<unnamed>");
        let result = &fixture["result"];
        assert!(
            validator.is_valid(result),
            "active fixture {name} is rejected by the active schema: {result}"
        );
        let op = result["operation"].as_str().unwrap_or("<missing>");
        if matches!(op, "metadata" | "helper.prepare") && result["ok"] == true {
            assert_eq!(
                result["data"]["schema_generations"],
                serde_json::json!([10])
            );
            let mut previous = result.clone();
            previous["data"]["schema_generations"] = serde_json::json!([9]);
            assert!(!validator.is_valid(&previous));
        }
        if op == "run.diff" && result["ok"] == true {
            let data = &result["data"];
            let coverage = &data["coverage"];
            let next = coverage["next"].as_u64().ok_or("missing next")?;
            let total = coverage["observed_bytes"].as_u64().ok_or("missing total")?;
            assert_eq!(
                coverage["from"]
                    .as_u64()
                    .ok_or("missing from")?
                    .checked_add(data["diff"].as_str().ok_or("missing diff")?.len() as u64),
                Some(next)
            );
            assert!(next <= total);
            assert_eq!(coverage["more"], next < total);
        }
        assert_eq!(op, name, "fixture {name} carries operation {op}");
        covered.insert(op.to_string());
    }

    let operations = schema["properties"]["operation"]["enum"]
        .as_array()
        .ok_or("schema has no operation enum")?;
    assert_eq!(operations.len(), 64);
    let request: Value = serde_json::from_str(include_str!("../schemas/request-v10.schema.json"))?;
    for (document, filename) in [
        (&request, "request-v10.schema.json"),
        (&schema, "result-v10.schema.json"),
    ] {
        assert_eq!(
            document["$id"],
            format!("https://github.com/starfield17/rhost/schemas/{filename}")
        );
    }
    let requests = request["properties"]["operation"]["enum"]
        .as_array()
        .ok_or("missing request operations")?;
    assert_eq!(requests.len(), 57);
    for op in requests {
        assert!(operations.contains(op), "missing result operation for {op}");
    }
    let mut missing = Vec::new();
    for op in operations {
        let op = op.as_str().ok_or("operation enum is not a string")?;
        if !covered.contains(op) {
            missing.push(op.to_string());
        }
    }
    assert!(
        missing.is_empty(),
        "no DTO case or fixture covers these schema operations: {missing:?}"
    );
    Ok(())
}
