// SPDX-License-Identifier: MPL-2.0
//! D2 v0.10.0 d2svgimport.ImportNode and lib/imageasset outcome contracts.
//! The import suites run the production importer
//! (`d2_rs_math::svg_import::import_labeled`); the asset suites run the
//! shared lexical validator.

/// Historical envelope fixtures exercise the shared lexical implementation.
#[cfg(all(test, feature = "oracle-fixtures"))]
fn validate_asset_envelope(source: &str) -> Result<(), String> {
    super::svg_asset_xml::validate(source)
}

#[cfg(all(test, feature = "oracle-fixtures"))]
mod tests {
    /// The production importer under the ImportNode capture hook's limits.
    fn production_import_error(svg: &str) -> String {
        let limits = [1 << 20, 64, 1000, 10000, 1 << 20, 10000, 1000, 64, 1000];
        d2_rs_math::svg_import::import_labeled("probe", svg.as_bytes(), limits, None, None)
            .err()
            .unwrap_or_default()
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn namespace_and_duplicate_outcomes_match_pristine_go_importer() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-import-namespace-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 51);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = production_import_error(row["svg"].as_str().unwrap());
            if actual != row["error"].as_str().unwrap() {
                failures.push(format!("{}: {actual:?} != {:?}", row["name"], row["error"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn raw_xml_outcomes_match_pristine_go_asset_validator() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-asset-xml-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 75);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = super::validate_asset_envelope(row["svg"].as_str().unwrap())
                .err()
                .unwrap_or_default();
            let expected = row["raw_error"].as_str().unwrap();
            let expected = if expected.is_empty() || expected.starts_with("unsupported SVG:") {
                expected.to_owned()
            } else {
                format!("malformed SVG: {expected}")
            };
            if actual != expected {
                failures.push(format!("{}: {actual:?} != {expected:?}", row["name"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn asset_envelope_outcomes_match_pristine_go_probe_resource() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-asset-envelope-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 82);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = super::validate_asset_envelope(row["svg"].as_str().unwrap())
                .err()
                .unwrap_or_default();
            if actual != row["error"].as_str().unwrap() {
                failures.push(format!("{}: {actual:?} != {:?}", row["name"], row["error"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn envelope_outcomes_match_pristine_go_importer() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-import-envelope-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 82);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = production_import_error(row["svg"].as_str().unwrap());
            if actual != row["error"].as_str().unwrap() {
                failures.push(format!("{}: {actual:?} != {:?}", row["name"], row["error"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn metadata_topology_and_parse_precedence_match_pristine_go_importer() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-import-topology-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 48);
        // The limits match the ImportNode capture hook.
        let limits = [1 << 20, 64, 1000, 10000, 1 << 20, 10000, 1000, 64, 1000];
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = d2_rs_math::svg_import::import_labeled(
                "probe",
                row["svg"].as_str().unwrap().as_bytes(),
                limits,
                None,
                None,
            )
            .err()
            .unwrap_or_default();
            if actual != row["error"].as_str().unwrap() {
                failures.push(format!("{}: {actual:?} != {:?}", row["name"], row["error"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn element_attribute_outcomes_match_pristine_go_importer() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-import-attribute-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 62);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = production_import_error(row["svg"].as_str().unwrap());
            let expected = row["error"].as_str().unwrap();
            if actual != expected {
                failures.push(format!(
                    "{}: actual={actual:?} expected={expected:?} XML={:?}",
                    row["name"].as_str().unwrap(),
                    roxmltree::Document::parse(row["svg"].as_str().unwrap()).err()
                ));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
    #[cfg(feature = "oracle-fixtures")]
    #[test]
    fn geometry_and_viewport_outcomes_match_pristine_go_importer() {
        let rows: serde_json::Value = serde_json::from_str(d2_rs_testdata::oracle_fixture!(
            "tests/fixtures/svg-import-viewport-outcomes-source-v090.json"
        ))
        .unwrap();
        assert_eq!(rows.as_array().unwrap().len(), 152);
        let mut failures = Vec::new();
        for row in rows.as_array().unwrap() {
            let actual = production_import_error(row["svg"].as_str().unwrap());
            if actual != row["error"].as_str().unwrap() {
                failures.push(format!("{}: {actual:?} != {:?}", row["name"], row["error"]));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
