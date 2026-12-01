#[path = "../examples/contract_cases.rs"]
mod contract_cases;

#[test]
fn actual_dtos_match_independent_schema() -> Result<(), Box<dyn std::error::Error>> {
    let cases = contract_cases::cases()?;
    assert_eq!(cases.len(), 38);
    for (name, raw, projection) in [
        (
            "active v8 schema",
            include_str!("../schemas/result-v8.schema.json"),
            None,
        ),
        (
            "frozen v7 validator",
            include_str!("../schemas/compat/result-v7-v7.0.0.schema.json"),
            Some(7),
        ),
        (
            "frozen v6 validator",
            include_str!("../schemas/compat/result-v6-v6.0.0.schema.json"),
            Some(6),
        ),
        (
            "published v4.1.0 v2 validator",
            include_str!("../schemas/compat/result-v2-v4.1.0.schema.json"),
            Some(2),
        ),
    ] {
        let schema: serde_json::Value = serde_json::from_str(raw)?;
        let validator = jsonschema::validator_for(&schema)?;
        for original in &cases {
            let mut case = original.clone();
            if let Some(version) = projection {
                case["schema_version"] = version.into();
                if case["operation"] == "version" {
                    case["data"]["schema_version"] = version.into();
                }
                // v7 raw session reads may carry `mode`, which older closed
                // envelopes do not define.
                if version < 7
                    && case["operation"] == "session.read"
                    && let Some(data) = case["data"].as_object_mut()
                {
                    data.remove("mode");
                }
            }
            if projection == Some(2) {
                if let Some(data) = case["data"].as_object_mut() {
                    data.remove("mutation");
                }
                if let Some(error) = case["error"].as_object_mut() {
                    error.remove("mutation");
                    error.remove("recovery");
                }
            }
            assert!(validator.is_valid(&case), "{name} rejected {case}");
            let mut missing = case.clone();
            missing
                .as_object_mut()
                .ok_or("not an object")?
                .remove("schema_version");
            assert!(!validator.is_valid(&missing));
        }
    }
    Ok(())
}

#[test]
fn published_v2_validator_detects_closed_object_growth() -> Result<(), Box<dyn std::error::Error>> {
    let schema: serde_json::Value = serde_json::from_str(include_str!(
        "../schemas/compat/result-v2-v4.1.0.schema.json"
    ))?;
    let validator = jsonschema::validator_for(&schema)?;
    let mut version = contract_cases::cases()?
        .into_iter()
        .find(|case| case["operation"] == "version" && case["ok"] == true)
        .ok_or("missing successful version case")?;
    version["schema_version"] = 2.into();
    version["data"]["schema_version"] = 2.into();
    assert!(validator.is_valid(&version));
    version["data"]
        .as_object_mut()
        .ok_or("version data is not an object")?
        .insert("future_required_field".to_string(), true.into());
    assert!(
        !validator.is_valid(&version),
        "a v2 closed-object addition must bump the schema generation"
    );
    Ok(())
}

#[test]
fn published_v410_validator_is_immutable() {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(include_bytes!(
        "../schemas/compat/result-v2-v4.1.0.schema.json"
    ));
    let expected = [
        0x94, 0xda, 0x74, 0xd3, 0xcf, 0x1b, 0x98, 0x57, 0xfe, 0x64, 0xb2, 0xc3, 0x99, 0x94, 0x7e,
        0xb4, 0x27, 0x4d, 0x79, 0x46, 0x5f, 0xe9, 0xff, 0xf1, 0x97, 0xf3, 0xaf, 0x55, 0xa0, 0x0b,
        0x50, 0xf3,
    ];
    assert_eq!(digest.as_slice(), &expected);
}

#[test]
fn published_v510_schemas_and_fixtures_are_immutable() {
    use sha2::{Digest, Sha256};
    for (bytes, expected) in [
        (
            include_bytes!("../schemas/result-v3.schema.json").as_slice(),
            "985aaa7cda107f5c08baa908faa91aaa462a2704ceb9172cdc26331efb2ba75e",
        ),
        (
            include_bytes!("../schemas/request-v3.schema.json").as_slice(),
            "d78a9e08bb67074ba189d75de46580bd2065433f822c93e085d5217370968342",
        ),
        (
            include_bytes!("fixtures/result-v3-valid.json").as_slice(),
            "b48f278cd472f99cb655c76f53e4a4f1f933b4e14a7f5757147c08a399e392b7",
        ),
    ] {
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn schema4_preserves_published_legacy_payload_acceptance() -> Result<(), Box<dyn std::error::Error>>
{
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../schemas/result-v3.schema.json"))?;
    let validator = jsonschema::validator_for(&schema)?;
    for mut case in contract_cases::cases()? {
        case["schema_version"] = 3.into();
        if case["operation"] == "version" {
            case["data"]["schema_version"] = 3.into();
        }
        if case["operation"] == "session.read"
            && let Some(data) = case["data"].as_object_mut()
        {
            data.remove("mode");
        }
        if let Some(error) = case["error"].as_object_mut() {
            error.remove("recovery");
        }
        assert!(
            validator.is_valid(&case),
            "published projection rejected {case}"
        );
    }
    Ok(())
}

/// The active fixture set and the active schema must agree, and they must both
/// line up with the hand-written DTO cases. This is the current-tree half of the
/// guard the archived Go harness used to hold (against a *frozen* fixture, which
/// is why it could only ever fail): every operation the active schema names has
/// a case, and every active fixture envelope passes the active schema.
#[test]
fn active_fixtures_and_cases_cover_every_schema_operation() -> Result<(), Box<dyn std::error::Error>>
{
    let schema: serde_json::Value =
        serde_json::from_str(include_str!("../schemas/result-v8.schema.json"))?;
    let validator = jsonschema::validator_for(&schema)?;

    let mut covered: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for case in contract_cases::cases()? {
        if let Some(op) = case["operation"].as_str() {
            covered.insert(op.to_string());
        }
    }

    let fixtures: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/result-v8-valid.json"))?;
    for fixture in &fixtures {
        let name = fixture["name"].as_str().unwrap_or("<unnamed>");
        let result = &fixture["result"];
        assert!(
            validator.is_valid(result),
            "active fixture {name} is rejected by the active schema: {result}"
        );
        let op = result["operation"].as_str().unwrap_or("<missing>");
        assert_eq!(op, name, "fixture {name} carries operation {op}");
        covered.insert(op.to_string());
    }

    let operations = schema["properties"]["operation"]["enum"]
        .as_array()
        .ok_or("schema has no operation enum")?;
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

#[test]
fn frozen_v6_schemas_are_immutable() {
    use sha2::{Digest, Sha256};
    for (bytes, expected) in [
        (
            include_bytes!("../schemas/request-v6.schema.json").as_slice(),
            "4f4ea9fa14d509a242c39b57309b791c744592a68d06b27f3e322d500d5608f8",
        ),
        (
            include_bytes!("../schemas/result-v6.schema.json").as_slice(),
            "30f13174f74f8747ee3e512807466d04421f87ad27bd037cd1e8f2eddaa149a3",
        ),
        (
            include_bytes!("../schemas/compat/request-v6-v6.0.0.schema.json").as_slice(),
            "4f4ea9fa14d509a242c39b57309b791c744592a68d06b27f3e322d500d5608f8",
        ),
        (
            include_bytes!("../schemas/compat/result-v6-v6.0.0.schema.json").as_slice(),
            "30f13174f74f8747ee3e512807466d04421f87ad27bd037cd1e8f2eddaa149a3",
        ),
        (
            include_bytes!("fixtures/result-v6-valid.json").as_slice(),
            "d8f91f56236e1d39449cfe01afb91c8d70c0bac13f1c21af2e9e0bb6b2837778",
        ),
    ] {
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, expected);
    }
}

#[test]
fn frozen_v6_validators_accept_v6_fixtures() -> Result<(), Box<dyn std::error::Error>> {
    let result: serde_json::Value = serde_json::from_str(include_str!(
        "../schemas/compat/result-v6-v6.0.0.schema.json"
    ))?;
    let validator = jsonschema::validator_for(&result)?;
    let fixtures: Vec<serde_json::Value> =
        serde_json::from_str(include_str!("fixtures/result-v6-valid.json"))?;
    for row in &fixtures {
        assert!(
            validator.is_valid(&row["result"]),
            "frozen v6 validator rejected {row}"
        );
    }
    let request: serde_json::Value = serde_json::from_str(include_str!(
        "../schemas/compat/request-v6-v6.0.0.schema.json"
    ))?;
    jsonschema::validator_for(&request)?;
    Ok(())
}

#[test]
fn published_v5_schemas_and_fixtures_are_immutable() -> Result<(), Box<dyn std::error::Error>> {
    use sha2::{Digest, Sha256};
    let result = include_str!("../schemas/result-v5.schema.json");
    let request = include_bytes!("../schemas/request-v5.schema.json");
    let fixture = include_str!("fixtures/result-v5-valid.json");

    for (bytes, expected) in [
        (
            result.as_bytes(),
            "27a0753f63837bef3cb775b65bd406bca5a4e5e3c26f0b9064d976c5ce700f73",
        ),
        (
            request.as_slice(),
            "cee3b3f68e04e8887277ed71b5b63bc41e51556947a47715de45408f3cfa3092",
        ),
        (
            fixture.as_bytes(),
            "4389a6781c64d6643ddab7d00315331b46f599ff558891dc59a1d32da64b30c5",
        ),
    ] {
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, expected);
    }
    let schema: serde_json::Value = serde_json::from_str(result)?;
    let validator = jsonschema::validator_for(&schema)?;
    for row in serde_json::from_str::<Vec<serde_json::Value>>(fixture)? {
        assert!(validator.is_valid(&row["result"]), "{row}");
    }
    Ok(())
}

#[test]
fn frozen_v7_schemas_are_immutable() {
    use sha2::{Digest, Sha256};
    for (bytes, expected) in [
        (
            include_bytes!("../schemas/compat/request-v7-v7.0.0.schema.json").as_slice(),
            "9ed91f96449272dc6f8716fb2599f3d53f6dc66264de3f7eccc2a4ded832545d",
        ),
        (
            include_bytes!("../schemas/compat/result-v7-v7.0.0.schema.json").as_slice(),
            "d17c430d2d3b0c04b04fd709495f4056851a7750ddcb36182ea1d2683b981a62",
        ),
    ] {
        let actual: String = Sha256::digest(bytes)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        assert_eq!(actual, expected);
    }
}
