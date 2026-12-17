use serde_json::json;
use um_desktop::logs::{
    diagnostic_text, logs_status, parse_log_line, read_log_file, sanitize_text, LogEntry, LogsView,
};
use um_desktop::overview::Tone;
use um_desktop::usage::read_request_logs;

mod common;
use common::TempDir;

fn at(text: &str) -> i64 {
    chrono::DateTime::parse_from_rfc3339(text)
        .expect("rfc3339")
        .timestamp_millis()
}

#[test]
fn gateway_control_and_api_headers_stay_out_of_display_and_diagnostics() {
    for key in ["X-Admin-Control", "CONTROL_TOKEN", "X-Api-Key"] {
        let field = json!({key: "TEST-local", "input_tokens": 123}).to_string();
        for line in [
            format!("{key}: TEST-local, input_tokens=123"),
            format!("{key}=TEST-local input_tokens=123"),
            field.clone(),
            json!({"note": field}).to_string(),
            field.replacen(
                key,
                &format!(r"\u{:04x}{}", key.as_bytes()[0], &key[1..]),
                1,
            ),
        ] {
            let entry = parse_log_line(&line);
            assert!(!entry.text.contains("TEST-"), "display: {key}");
            for text in [&line, &entry.text] {
                let diagnostic = diagnostic_text(text);
                assert!(!diagnostic.contains("TEST-"), "copy: {key}");
                assert!(
                    diagnostic.contains("input_tokens") && diagnostic.contains("123"),
                    "copy keeps safe counts: {key}: {diagnostic}"
                );
            }
            assert!(entry.text.contains("input_tokens") && entry.text.contains("123"));
        }
    }
    let counts = "x-admin-control-count=1 control_token_age_ms=8 input_tokens=123";
    assert_eq!(sanitize_text(counts), counts);
    assert_eq!(diagnostic_text(counts), counts);
}

#[test]
fn bare_management_values_end_at_the_next_field_or_line() {
    for key in ["X-Api-Key", "x-admin-control", "control_token"] {
        for value in [
            "first;TEST-TAIL",
            "first,TEST-TAIL",
            "first&TEST-TAIL",
            "first|TEST-TAIL",
            "first)TEST-TAIL",
            "first TEST-TAIL",
            "{first}TEST-TAIL",
            "字节;TEST-TAIL==",
        ] {
            for delimiter in [" ", ", ", "; ", "\t", "\r\n"] {
                let raw = format!("KEEP-ME {key}: {value}{delimiter}input_tokens=123");
                let display = sanitize_text(&raw);
                for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                    assert!(!text.contains("TEST-"), "{key} {value} {text}");
                    assert!(text.contains("input_tokens=123"), "{key} {value} {text}");
                    assert!(text.contains("KEEP-ME"), "{key} {value} {text}");
                }
            }
        }
    }
}

#[test]
fn unquoted_json_management_values_keep_safe_counts_without_leaking_tails() {
    for key in ["X-Api-Key", "x-admin-control", "control_token"] {
        for value in [
            "first,TEST-TAIL",
            "first;TEST-TAIL",
            "first;signature=TEST-TAIL",
            "{first}TEST-TAIL",
            r#""first"TEST-TAIL"#,
        ] {
            let raw = format!(r#"{{"{key}": {value},"input_tokens":123,"safe":"KEEP-ME"}}"#);
            let display = sanitize_text(&raw);
            for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                assert!(!text.contains("TEST-"), "{key} {value}: {text}");
                assert!(
                    text.contains("\"input_tokens\":123"),
                    "{key} {value}: {text}"
                );
                assert!(
                    text.contains("\"safe\":\"KEEP-ME\""),
                    "{key} {value}: {text}"
                );
            }
        }
    }
}

#[test]
fn management_values_mask_unknown_fields_until_safe_metrics() {
    for key in ["X-Api-Key", "x-admin-control", "control_token"] {
        for raw in [
            format!("KEEP-ME {key}: first;signature=TEST-TAIL input_tokens=123"),
            format!("KEEP-ME {key}: first;abc= input_tokens=123"),
            format!("KEEP-ME {key}: first;foo:TEST-TAIL input_tokens=123"),
            format!("KEEP-ME {key}: \"first\"TEST-TAIL input_tokens=123"),
            format!("KEEP-ME {key}: first;signature=TEST-TAIL\r\ninput_tokens=123"),
        ] {
            let display = sanitize_text(&raw);
            for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                assert!(!text.contains("TEST-"), "{key}: {text}");
                assert!(!text.contains("abc="), "{key}: {text}");
                assert!(!text.contains("signature="), "{key}: {text}");
                assert!(text.contains("input_tokens=123"), "{key}: {text}");
                assert!(text.contains("KEEP-ME"), "{key}: {text}");
            }
        }
    }
}

#[test]
fn quoted_management_values_mask_punctuation_and_suffix_while_keeping_safe_counts() {
    for key in [
        "X-Api-Key",
        "x-api-key",
        "x_api_key",
        "x-admin-control",
        "x_admin_control",
        "control_token",
    ] {
        for raw in [
            format!(r#"KEEP-ME {key}: "first";TEST-TAIL input_tokens=123"#),
            format!(r#"KEEP-ME {key}: "first" TEST-TAIL input_tokens=123"#),
            format!(r#"KEEP-ME {key}: 'first second, third';TEST-TAIL input_tokens=123"#),
        ] {
            let display = sanitize_text(&raw);
            for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                assert!(!text.contains("TEST-"), "{raw} -> {text}");
                assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
                assert!(text.contains("input_tokens=123"), "{raw} -> {text}");
            }
        }
    }
}

#[test]
fn valid_and_inline_json_management_values_keep_safe_fields_and_context() {
    for key in ["X-Api-Key", "x-admin-control", "control_token"] {
        let valid =
            format!(r#"{{"{key}":"first second, third","safe":"KEEP-ME","input_tokens":123}}"#);
        let spaced = format!(
            r#"{{ "{key}" : "first second, third" , "safe" : "KEEP-ME" , "input_tokens" : 123 }}"#
        );
        let inline = format!(
            r#"KEEP-ME {{"{key}":"first second, third","safe":"KEEP-ME","input_tokens":123}} TAIL-ME"#
        );
        for json in [&valid, &spaced] {
            let display = sanitize_text(json);
            assert!(!display.contains("first"), "{json} -> {display}");
            assert!(!display.contains("TEST-"), "{json} -> {display}");
            assert!(
                serde_json::from_str::<serde_json::Value>(&display).is_ok(),
                "{json} -> {display}"
            );
            assert!(
                display.contains(r#""safe""#)
                    && display.contains("KEEP-ME")
                    && display.contains(r#""input_tokens""#)
                    && display.contains("123"),
                "{json} -> {display}"
            );
            let diagnostic = diagnostic_text(json);
            assert!(!diagnostic.contains("first"), "{json} -> {diagnostic}");
            assert!(!diagnostic.contains("TEST-"), "{json} -> {diagnostic}");
            assert!(
                diagnostic.contains("KEEP-ME")
                    && diagnostic.contains("input_tokens")
                    && diagnostic.contains("123"),
                "{json} -> {diagnostic}"
            );
        }

        let display = sanitize_text(&inline);
        for text in [
            &display,
            &diagnostic_text(&inline),
            &diagnostic_text(&display),
        ] {
            assert!(!text.contains("first"), "{inline} -> {text}");
            assert!(!text.contains("TEST-"), "{inline} -> {text}");
            for safe in [
                "KEEP-ME",
                "TAIL-ME",
                r#""safe":"KEEP-ME""#,
                r#""input_tokens":123"#,
            ] {
                assert!(text.contains(safe), "missing {safe}: {inline} -> {text}");
            }
        }
    }
}

#[test]
fn quoted_management_values_keep_safe_metrics_after_punctuation_and_suffix() {
    for key in ["X-Api-Key", "x-admin-control", "control_token"] {
        for delimiter in [",", ";", "&", "|", ")", "}", "]"] {
            for separator in ["", " "] {
                let with_suffix = format!(
                    r#"KEEP-ME {key}: "first second, third"{delimiter}{separator}TEST-TAIL input_tokens=123 TAIL-ME"#
                );
                let display = sanitize_text(&with_suffix);
                for text in [
                    &display,
                    &diagnostic_text(&with_suffix),
                    &diagnostic_text(&display),
                ] {
                    assert!(!text.contains("TEST-"), "{with_suffix} -> {text}");
                    for safe in ["KEEP-ME", "input_tokens=123", "TAIL-ME"] {
                        assert!(
                            text.contains(safe),
                            "missing {safe}: {with_suffix} -> {text}"
                        );
                    }
                }

                let direct_metric = format!(
                    r#"KEEP-ME {key}: "first second, third"{delimiter}{separator}input_tokens=123 TAIL-ME"#
                );
                let display = sanitize_text(&direct_metric);
                for text in [
                    &display,
                    &diagnostic_text(&direct_metric),
                    &diagnostic_text(&display),
                ] {
                    assert!(!text.contains("first"), "{direct_metric} -> {text}");
                    for safe in ["KEEP-ME", "input_tokens=123", "TAIL-ME"] {
                        assert!(
                            text.contains(safe),
                            "missing {safe}: {direct_metric} -> {text}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn single_quoted_management_values_stay_masked_when_copied_from_display() {
    for key in [
        "x-api-key",
        "x_api_key",
        "X-Admin-Control",
        "x_admin_control",
        "control_token",
    ] {
        for prefix in ["", "my_", "my-"] {
            for value in [
                "TEST-local",
                r#"TEST-v \" TEST-v2"#,
                r#"TEST-v " TEST-v2"#,
                r#"TEST-\'v, ]TEST-tail"#,
            ] {
                let line = format!(
                    "prefix {{'{prefix}{key}':'{value}','safe':'KEEP-ME','input_tokens':123}} suffix"
                );
                let display = sanitize_text(&line);
                for text in [&display, &sanitize_text(&display)] {
                    assert!(!text.contains("TEST-"), "{line} -> {text}");
                    assert!(text.contains("KEEP-ME"), "{line} -> {text}");
                    assert!(text.contains("'input_tokens':123"), "{line} -> {text}");
                }
                for text in [diagnostic_text(&line), diagnostic_text(&display)] {
                    assert!(!text.contains("TEST-"), "{line} -> {text}");
                    if prefix.is_empty() {
                        assert!(text.contains("KEEP-ME"), "{line} -> {text}");
                        assert!(text.contains("'input_tokens':123"), "{line} -> {text}");
                    } else {
                        assert_eq!(text, "[敏感字段已隐藏]");
                    }
                }
            }
        }
    }
}

#[test]
fn nested_management_values_keep_their_parent_and_sibling_fields() {
    for value in [
        r#"{"a":"TEST-local"}"#,
        r#"["TEST-local"]"#,
        "123",
        "false",
        "null",
    ] {
        for raw in [
            format!(r#"{{"outer":{{"x-api-key":{value}}},"safe":"KEEP-ME","input_tokens":123}}"#),
            format!(r#"{{"outer":[[{{"x-api-key":{value}}},"KEEP-ME"]],"input_tokens":123}}"#),
        ] {
            let display = sanitize_text(&raw);
            for text in [
                display.clone(),
                diagnostic_text(&raw),
                diagnostic_text(&display),
            ] {
                assert!(!text.contains("TEST-"), "{raw} -> {text}");
                assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
                let row: serde_json::Value =
                    serde_json::from_str(&text).expect("valid redacted JSON");
                assert_eq!(row["input_tokens"], 123);
                let key = if row["outer"].is_array() {
                    &row["outer"][0][0]["x-api-key"]
                } else {
                    &row["outer"]["x-api-key"]
                };
                assert_eq!(key, "[redacted]", "{raw} -> {text}");
            }
        }
    }
}

#[test]
fn management_values_in_serialized_logs_hide_attached_tails() {
    for raw in [
        r#"{"note":"{\"x-api-key\":\"TEST-local\"}TEST-TAIL","input_tokens":123}"#,
        r#"{"note":"{\"control_token\":[\"TEST-local\"]} TEST-TAIL","input_tokens":123}"#,
    ] {
        let display = sanitize_text(raw);
        for text in [&display, &diagnostic_text(raw), &diagnostic_text(&display)] {
            assert!(!text.contains("TEST-"), "{raw} -> {text}");
            assert!(
                text.contains("input_tokens") && text.contains("123"),
                "{raw} -> {text}"
            );
        }
    }
}

#[test]
fn single_quoted_management_keys_support_unicode_escapes_and_adjacent_text() {
    for prefix in ["", "中文", "前缀：", "info9"] {
        for key in ["x-api-key", r"x-api\u002dkey", r"control\u005ftoken"] {
            let raw = format!(
                r#"{{{prefix}'{key}':'TEST-local " TEST-tail','safe':'KEEP-ME','input_tokens':123}}"#
            );
            let display = sanitize_text(&raw);
            for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                assert!(!text.contains("TEST-"), "{raw} -> {text}");
                assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
                assert!(
                    text.contains("input_tokens") && text.contains("123"),
                    "{raw} -> {text}"
                );
            }
        }
    }
}

#[test]
fn isolated_closers_after_quoted_management_keys_do_not_leak_tails() {
    for key in [
        "x-api-key",
        "x_api_key",
        "X-Admin-Control",
        "x_admin_control",
        "control_token",
    ] {
        for quote in ['"', '\''] {
            for closer in ["}", "]", ",}", ",]", " } ", " ] ", " ,} ", " ,] "] {
                let raw = format!(
                    "KEEP-ME {quote}{key}{quote}: {quote}first second, third{quote}{closer}TEST-TAIL input_tokens=123 TAIL-ME"
                );
                let display = sanitize_text(&raw);
                for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                    assert!(!text.contains("TEST-"), "{raw} -> {text}");
                    assert!(!text.contains("first"), "{raw} -> {text}");
                    assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
                    assert!(text.contains("input_tokens=123"), "{raw} -> {text}");
                    assert!(text.contains("TAIL-ME"), "{raw} -> {text}");
                }
            }

            for incomplete in [
                format!("KEEP-ME {quote}{key}{quote}: {quote}first{quote}   "),
                format!("KEEP-ME {quote}{key}{quote}: {quote}first{quote},   "),
                format!("KEEP-ME {quote}{key}{quote}: {quote}first{quote} , }}   "),
                format!("KEEP-ME {quote}{key}{quote}: {quote}first{quote} , ]   "),
            ] {
                let display = sanitize_text(&incomplete);
                for text in [
                    &display,
                    &diagnostic_text(&incomplete),
                    &diagnostic_text(&display),
                ] {
                    assert!(!text.contains("first"), "{incomplete} -> {text}");
                    assert!(text.contains("KEEP-ME"), "{incomplete} -> {text}");
                }
            }
        }
    }
}

#[test]
fn bare_management_values_before_closers_do_not_leak_spaced_tails() {
    for key in [
        "x-api-key",
        "x_api_key",
        "X-Admin-Control",
        "x_admin_control",
        "control_token",
    ] {
        for closer in ["}", "]", ",}", ",]"] {
            for raw in [
                format!(r#"KEEP-ME {{"{key}": first{closer} TEST-TAIL input_tokens=123 TAIL-ME"#),
                format!(r#"KEEP-ME {{"{key}": first {closer} TEST-TAIL input_tokens=123 TAIL-ME"#),
                format!(r#"KEEP-ME {{"{key}": first{closer}TEST-TAIL input_tokens=123 TAIL-ME"#),
            ] {
                let display = sanitize_text(&raw);
                for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                    assert!(!text.contains("TEST-"), "{raw} -> {text}");
                    assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
                    assert!(text.contains("input_tokens=123"), "{raw} -> {text}");
                    assert!(text.contains("TAIL-ME"), "{raw} -> {text}");
                }
            }
        }
    }
}

#[test]
fn prefixed_json_management_keys_keep_safe_fields_in_display_and_hide_diagnostic() {
    let prefixed_management = [
        "my_x_api_key",
        "my-x-api-key",
        "my_x_admin_control",
        "my-x-admin-control",
        "my_control_token",
        "my-control-token",
    ];
    let prefixed_token = ["my_token", "my-token"];

    for key in prefixed_management.iter().chain(prefixed_token.iter()) {
        for raw in [
            format!(r#"{{"{key}":"TEST-local","safe":"KEEP-ME","input_tokens":123}}"#),
            format!(
                r#"{{"{key}":"first}}TEST-TAIL, second","safe":"KEEP-ME","input_tokens":123}}"#
            ),
            format!(r#"{{"{key}":"TEST-local", "safe": "KEEP-ME", "input_tokens": 123}}"#),
        ] {
            let display = sanitize_text(&raw);
            assert!(!display.contains("TEST-"), "{raw} -> {display}");
            assert!(!display.contains("first"), "{raw} -> {display}");
            assert!(display.contains("KEEP-ME"), "{raw} -> {display}");
            assert!(display.contains("input_tokens"), "{raw} -> {display}");
            assert!(display.contains("123"), "{raw} -> {display}");
            assert_eq!(diagnostic_text(&raw), "[敏感字段已隐藏]", "{raw}");
            assert_eq!(
                diagnostic_text(&display),
                "[敏感字段已隐藏]",
                "{raw} -> {display}"
            );
        }
    }

    for key in prefixed_management {
        for raw in [
            format!(r#"{{'{key}':'TEST-local','safe':'KEEP-ME','input_tokens':123}}"#),
            format!(
                r#"{{'{key}':'first}}TEST-TAIL, second','safe':'KEEP-ME','input_tokens':123}}"#
            ),
        ] {
            let display = sanitize_text(&raw);
            assert!(!display.contains("TEST-"), "{raw} -> {display}");
            assert!(!display.contains("first"), "{raw} -> {display}");
            assert!(display.contains("KEEP-ME"), "{raw} -> {display}");
            assert!(display.contains("input_tokens"), "{raw} -> {display}");
            assert!(display.contains("123"), "{raw} -> {display}");
            let diagnostic = diagnostic_text(&raw);
            assert!(!diagnostic.contains("TEST-"), "{raw} -> {diagnostic}");
            if key == "my-control-token" {
                assert!(diagnostic.contains("KEEP-ME"), "{raw} -> {diagnostic}");
                assert!(diagnostic.contains("input_tokens"), "{raw} -> {diagnostic}");
            } else {
                assert_eq!(diagnostic, "[敏感字段已隐藏]", "{raw}");
                assert_eq!(
                    diagnostic_text(&display),
                    "[敏感字段已隐藏]",
                    "{raw} -> {display}"
                );
            }
        }
    }

    for key in prefixed_token {
        let raw = format!(r#"{{'{key}':'TEST-local','safe':'KEEP-ME','input_tokens':123}}"#);
        let display = sanitize_text(&raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        assert!(!display.contains("first"), "{raw} -> {display}");
        assert!(display.contains("KEEP-ME"), "{raw} -> {display}");
        assert!(display.contains("input_tokens"), "{raw} -> {display}");
        assert!(display.contains("123"), "{raw} -> {display}");
        assert!(!diagnostic_text(&raw).contains("TEST-"), "{raw}");
    }
}

#[test]
fn nested_inline_json_preserves_safe_fields_for_exact_and_prefixed_management_keys() {
    for key in [
        "x-api-key",
        "x_api_key",
        "X-Admin-Control",
        "x_admin_control",
        "control_token",
        "my_x_api_key",
        "my-x-api-key",
        "my_token",
    ] {
        let raw = format!(
            r#"KEEP-ME {{"outer":{{"{key}":"TEST-local","safe":"KEEP-ME"}},"input_tokens":123}} TAIL-ME"#
        );
        let display = sanitize_text(&raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        assert!(!display.contains("first"), "{raw} -> {display}");
        assert!(
            display.contains(r#""safe":"KEEP-ME""#),
            "{raw} -> {display}"
        );
        assert!(
            display.contains(r#""input_tokens":123"#),
            "{raw} -> {display}"
        );
        assert!(display.contains("TAIL-ME"), "{raw} -> {display}");
        if key.starts_with("my") {
            assert_eq!(diagnostic_text(&raw), "[敏感字段已隐藏]", "{raw}");
        } else {
            let diagnostic = diagnostic_text(&raw);
            assert!(!diagnostic.contains("TEST-"), "{raw} -> {diagnostic}");
            assert!(diagnostic.contains("KEEP-ME"), "{raw} -> {diagnostic}");
            assert!(diagnostic.contains("input_tokens"), "{raw} -> {diagnostic}");
            assert!(diagnostic.contains("123"), "{raw} -> {diagnostic}");
        }
    }
}

#[test]
fn escaped_prefixed_json_management_keys_redact_nested_values_and_hide_diagnostic() {
    for (key, decoded_key) in [
        ("my-x-api-key", "my-x-api-key"),
        (r"my-x-api\u002dkey", "my-x-api-key"),
        ("my_x_api_key", "my_x_api_key"),
        (r"my_x_api\u005fkey", "my_x_api_key"),
    ] {
        for raw in [
            format!(r#"{{"outer":{{"{key}":"TEST-local","safe":"KEEP-ME","input_tokens":123}}}}"#),
            format!(r#"{{"outer":[{{"{key}":"TEST-local"}},"KEEP-ME"],"input_tokens":123}}"#),
        ] {
            let display = sanitize_text(&raw);
            assert!(!display.contains("TEST-"), "{raw} -> {display}");
            assert!(display.contains("KEEP-ME"), "{raw} -> {display}");
            assert!(
                display.contains(r#""input_tokens":123"#),
                "{raw} -> {display}"
            );
            assert_eq!(sanitize_text(&display), display, "{raw} -> {display}");
            assert_eq!(diagnostic_text(&raw), "[敏感字段已隐藏]", "{raw}");
            assert_eq!(
                diagnostic_text(&display),
                "[敏感字段已隐藏]",
                "{raw} -> {display}"
            );
            let row: serde_json::Value =
                serde_json::from_str(&display).expect("valid redacted JSON");
            let redacted = if let Some(outer) = row.get("outer").and_then(|value| value.as_object())
            {
                assert_eq!(outer["input_tokens"], 123, "{raw} -> {display}");
                &outer[decoded_key]
            } else {
                assert_eq!(row["input_tokens"], 123, "{raw} -> {display}");
                &row["outer"][0][decoded_key]
            };
            assert_eq!(redacted, "[redacted]", "{raw} -> {display}");
        }
    }
}

#[test]
fn single_quoted_escaped_prefixed_keys_decode_unicode_without_breaking_backslashes() {
    for key in [r"my\'x-api\u002dkey", r"my\\\'x-api\u002dkey"] {
        let raw =
            format!(r#"{{'outer':{{'{key}':'TEST-local','safe':'KEEP-ME','input_tokens':123}}}}"#);
        let display = sanitize_text(&raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        assert!(display.contains("'safe':'KEEP-ME'"), "{raw} -> {display}");
        assert!(display.contains("'input_tokens':123"), "{raw} -> {display}");
        assert_eq!(sanitize_text(&display), display, "{raw} -> {display}");
        assert_eq!(diagnostic_text(&raw), "[敏感字段已隐藏]", "{raw}");
        assert_eq!(
            diagnostic_text(&display),
            "[敏感字段已隐藏]",
            "{raw} -> {display}"
        );
    }

    let literal_backslash = r#"{{'outer':{'my-x-api\\u002dkey':'KEEP-ME','input_tokens':123}}}"#;
    let display = sanitize_text(literal_backslash);
    assert_eq!(display, literal_backslash, "{display}");
}

#[test]
fn nested_trailing_comma_closers_keep_outer_safe_fields() {
    for raw in [
        r#"{"outer":{"x-api-key":"TEST-local",},"safe":"KEEP-ME","input_tokens":123}"#,
        r#"{"outer":[{"x-api-key":"TEST-local",},],"safe":"KEEP-ME","input_tokens":123}"#,
        r#"{"outer":[{"x-api-key":"TEST-local"},],"safe":"KEEP-ME","input_tokens":123}"#,
    ] {
        let display = sanitize_text(&raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        assert!(
            display.contains(r#""safe":"KEEP-ME""#),
            "{raw} -> {display}"
        );
        assert!(
            display.contains(r#""input_tokens":123"#),
            "{raw} -> {display}"
        );
        assert!(display.contains("[redacted]"), "{raw} -> {display}");
        assert_eq!(sanitize_text(&display), display, "{raw} -> {display}");
        let diagnostic = diagnostic_text(&raw);
        assert!(!diagnostic.contains("TEST-"), "{raw} -> {diagnostic}");
        assert!(diagnostic.contains("KEEP-ME"), "{raw} -> {diagnostic}");
        assert!(diagnostic.contains("123"), "{raw} -> {diagnostic}");
    }
}

#[test]
fn recovery_after_a_damaged_closer_resumes_at_a_quoted_object_member() {
    for raw in [
        r#"{"outer":{"x-api-key":"TEST-local"}TEST-TAIL,"detail":"KEEP-ME","input_tokens":123}"#,
        r#"{"outer":{"x-api-key":{"a":"TEST-local"}TEST-TAIL,"reason":"KEEP-ME","input_tokens":123}}"#,
        r#"{"outer":{"control_token":[{"n":"TEST-local"}] TEST-TAIL,"reason":"KEEP-ME","input_tokens":123}}"#,
        r#"{"outer":{'x-api-key':'TEST-local'}TEST-TAIL,'detail':'KEEP-ME',"input_tokens":123}"#,
        r#"{"outer":{"x-api-key":TEST-local}TEST-TAIL,"password":"TEST-more","detail":"KEEP-ME","input_tokens":123}"#,
    ] {
        let display = sanitize_text(raw);
        for text in [&display, &sanitize_text(&display)] {
            assert!(!text.contains("TEST-"), "{raw} -> {text}");
            assert!(text.contains("KEEP-ME"), "{raw} -> {text}");
            assert!(text.contains("123"), "{raw} -> {text}");
        }
        let diagnostic = diagnostic_text(raw);
        if raw.contains("password") {
            assert_eq!(diagnostic, "[敏感字段已隐藏]");
        } else {
            assert!(!diagnostic.contains("TEST-"));
            assert!(diagnostic.contains("KEEP-ME"));
            assert!(diagnostic.contains("123"));
        }
    }
    for raw in [
        r#"X-Api-Key: first}TEST-local,"detail":"TEST-TAIL" input_tokens=123"#,
        r#"{"outer":{"x-api-key":"first"}TEST-local,"detail"="TEST-TAIL" input_tokens=123}"#,
    ] {
        let display = sanitize_text(raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        assert!(display.contains("123"), "{raw} -> {display}");
    }
}

#[test]
fn irregular_closing_tails_are_masked_while_keeping_reason_and_metrics() {
    for raw in [
        r#"{"outer":{"x-api-key":"TEST-local"}TEST-TAIL,"reason":"timeout","input_tokens":123}"#,
        r#"{"outer":{"x-api-key":TEST-local}TEST-TAIL,"reason":"timeout","input_tokens":123}"#,
        r#"{"outer":{"x-api-key":"TEST-local"}TEST-TAIL},"reason":"timeout","input_tokens":123}"#,
    ] {
        let display = sanitize_text(&raw);
        assert!(!display.contains("TEST-local"), "{raw} -> {display}");
        assert!(!display.contains("TEST-TAIL"), "{raw} -> {display}");
        assert!(
            display.contains(r#""reason":"timeout""#),
            "{raw} -> {display}"
        );
        assert!(
            display.contains(r#""input_tokens":123"#),
            "{raw} -> {display}"
        );
        assert_eq!(sanitize_text(&display), display, "{raw} -> {display}");
        let diagnostic = diagnostic_text(&raw);
        assert!(!diagnostic.contains("TEST-local"), "{raw} -> {diagnostic}");
        assert!(!diagnostic.contains("TEST-TAIL"), "{raw} -> {diagnostic}");
        assert!(diagnostic.contains("timeout"), "{raw} -> {diagnostic}");
        assert!(diagnostic.contains("123"), "{raw} -> {diagnostic}");
    }

    let closed = sanitize_text(
        r#"{"outer":{"x-api-key":"TEST-local"}TEST-TAIL},"reason":"timeout","input_tokens":123}"#,
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&closed).is_ok(),
        "{closed}"
    );

    let free_text = "KEEP-ME X-Api-Key: first,foo=TEST-TAIL input_tokens=123";
    let display = sanitize_text(free_text);
    assert!(!display.contains("TEST-TAIL"), "{display}");
    assert!(display.contains("KEEP-ME"), "{display}");
    assert!(display.contains("input_tokens=123"), "{display}");

    let free_text_reason = "KEEP-ME X-Api-Key: first,reason=TEST-TAIL input_tokens=123";
    let display = sanitize_text(free_text_reason);
    assert!(!display.contains("TEST-TAIL"), "{display}");
    assert!(display.contains("KEEP-ME"), "{display}");
    assert!(display.contains("input_tokens=123"), "{display}");
}

#[test]
fn diagnostic_hides_unrecognized_management_key_mentions() {
    for line in [
        "control_token is set TEST-UNKNOWN input_tokens=123",
        "X-Admin-Control is set TEST-UNKNOWN input_tokens=123",
        "CONTROL_TOKEN unavailable TEST-UNKNOWN input_tokens=123",
        "x_api_key is set TEST-UNKNOWN input_tokens=123",
        "x_admin_control unavailable TEST-UNKNOWN input_tokens=123",
    ] {
        assert_eq!(diagnostic_text(line), "[敏感字段已隐藏]", "{line}");
    }
}

#[test]
fn diagnostic_safe_metrics_require_a_left_boundary() {
    for line in [
        "my-x-admin-control-count=1 input_tokens=123",
        "my-x-admin-control-count=TEST-tail input_tokens=123",
        "my-control_token_age_ms=8 input_tokens=123",
        "my_control_token_age_ms=8 input_tokens=123",
        "prefix-x-admin-control-count=1 input_tokens=123",
    ] {
        assert_eq!(diagnostic_text(line), "[敏感字段已隐藏]", "{line}");
    }
    for safe in [
        "x-admin-control-count=1 control_token_age_ms=8 input_tokens=123",
        "KEEP-ME,x-admin-control-count=1 control_token_age_ms=8 input_tokens=123",
        "{\"x-admin-control-count\":1,\"control_token_age_ms\":8,\"input_tokens\":123}",
    ] {
        assert_eq!(diagnostic_text(safe), safe, "{safe}");
    }
}

#[test]
fn underscore_management_aliases_and_prefixed_variants_have_explicit_boundaries() {
    for key in ["x_api_key", "x_admin_control"] {
        for raw in [
            format!("KEEP-ME {key}: TEST-local;TEST-TAIL input_tokens=123 TAIL-ME"),
            format!("KEEP-ME {key}=TEST-local input_tokens=123 TAIL-ME"),
            format!(r#"{{"{key}":"TEST-local","safe":"KEEP-ME","input_tokens":123}}"#),
        ] {
            let display = sanitize_text(&raw);
            for text in [&display, &diagnostic_text(&raw), &diagnostic_text(&display)] {
                assert!(!text.contains("TEST-"), "{raw} -> {text}");
                for safe in ["KEEP-ME", "input_tokens", "123"] {
                    assert!(text.contains(safe), "missing {safe}: {raw} -> {text}");
                }
            }
        }
    }

    for prefixed in [
        "my_x_api_key",
        "my-x-api-key",
        "my_x_admin_control",
        "my-x-admin-control",
        "my_token",
        "my-token",
    ] {
        let raw = format!("KEEP-ME {prefixed}=TEST-local input_tokens=123 TAIL-ME");
        let display = sanitize_text(&raw);
        for text in [&display] {
            assert!(!text.contains("TEST-"), "{raw} -> {text}");
            for safe in ["KEEP-ME", "input_tokens=123", "TAIL-ME"] {
                assert!(text.contains(safe), "missing {safe}: {raw} -> {text}");
            }
        }
        assert_eq!(diagnostic_text(&raw), "[敏感字段已隐藏]", "{raw}");
        assert_eq!(
            diagnostic_text(&display),
            "[敏感字段已隐藏]",
            "{raw} -> {display}"
        );
    }

    let safe = "input_tokens=123 output_tokens=45 cached_input_tokens=67 x-admin-control-count=1 control_token_age_ms=8 my_input_tokens=123";
    assert_eq!(sanitize_text(safe), safe);
    assert_eq!(diagnostic_text(safe), safe);
}

#[test]
fn prefixed_sk_secret_variants_are_redacted_without_touching_token_metrics() {
    for raw in [
        "KEEP-ME my_sk-TEST-TAIL input_tokens=123 TAIL-ME",
        "KEEP-ME my-sk-TEST-TAIL input_tokens=123 TAIL-ME",
    ] {
        let display = sanitize_text(raw);
        assert!(!display.contains("TEST-"), "{raw} -> {display}");
        for safe in ["KEEP-ME", "input_tokens=123", "TAIL-ME"] {
            assert!(display.contains(safe), "missing {safe}: {raw} -> {display}");
        }
        assert_eq!(diagnostic_text(raw), "[敏感字段已隐藏]", "{raw}");
        assert_eq!(
            diagnostic_text(&display),
            "[敏感字段已隐藏]",
            "{raw} -> {display}"
        );
    }

    let safe = "input_tokens=123 output_tokens=45 cached_input_tokens=67 token_iat=123 control_token_age_ms=8 x-admin-control-count=1";
    assert_eq!(sanitize_text(safe), safe);
    assert_eq!(diagnostic_text(safe), safe);
}

#[test]
fn diagnostic_keeps_whole_line_hidden_for_mixed_or_unrecognized_sensitive_text() {
    let counts = "input_tokens=123";
    for line in [
        format!("X-Api-Key=TEST-local password=TEST-PASS {counts}"),
        format!("X-Api-Key=TEST-local Authorization: Bearer TEST-AUTH {counts}"),
        format!("X-Api-Key=TEST-local cookie=TEST-COOKIE {counts}"),
        format!("X-Api-Key=TEST-local prompt=TEST-PROMPT {counts}"),
        format!("X-Api-Key=TEST-local content=TEST-CONTENT {counts}"),
        format!("X-Api-Key=TEST-local body=TEST-BODY {counts}"),
        format!("X-Api-Key=TEST-local api_key=TEST-KEY {counts}"),
        format!("X-Api-Key=TEST-local access_token=TEST-TOKEN {counts}"),
        format!("X-Api-Key=TEST-local my_token=TEST-OTHER {counts}"),
        format!("X-Api-Key=TEST-local my-x-api-key=TEST-UNKNOWN {counts}"),
        format!("X-Api-Key=TEST-local user@example.com {counts}"),
        format!("X-Api-Key is set TEST-UNKNOWN {counts}"),
        format!("control_token=TEST-local password=TEST-PASS {counts}"),
        format!("control_token=TEST-local my_token=TEST-OTHER {counts}"),
        format!("control_token=TEST-local user@example.com {counts}"),
        format!("{{\"X-Api-Key\":\"TEST-local\",\"password\":\"TEST-PASS\",\"input_tokens\":123}}"),
        format!(
            "{{\"X-Api-Key\":\"TEST-local\",\"note\":\"X-Api-Key is set\",\"input_tokens\":123}}"
        ),
        format!("{{\"my-control_token\":\"TEST-local\",\"input_tokens\":123}}"),
    ] {
        let diagnostic = diagnostic_text(&line);
        assert!(!diagnostic.contains("TEST-"), "{diagnostic}");
        assert!(!diagnostic.contains("123"), "{diagnostic}");
    }
}

#[test]
fn json_string_inline_and_serialized_key_secrets_do_not_leak() {
    for raw in [
        r#"{"note":"password=first,TEST-COMMA","safe":"KEEP-ME"}"#,
        r#"{"note":"password={first}TEST","safe":"KEEP-ME"}"#,
    ] {
        let redacted = sanitize_text(raw);
        assert!(!redacted.contains("TEST"), "{redacted}");
        assert!(redacted.contains("\"safe\":\"KEEP-ME\""), "{redacted}");
        assert_eq!(diagnostic_text(raw), "[敏感字段已隐藏]");
    }

    let serialized_key = r#"{"{\"password\":\"TEST-KEY\"}":"safe"}"#;
    let redacted = sanitize_text(serialized_key);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("\"safe\""), "{redacted}");
    assert_eq!(diagnostic_text(serialized_key), "[敏感字段已隐藏]");

    let safe_text = r#"{"note":"normal text with safe=KEEP-ME","safe":"KEEP-ME"}"#;
    assert_eq!(sanitize_text(safe_text), safe_text);
    assert_eq!(diagnostic_text(safe_text), safe_text);
}

#[test]
fn deep_serialized_secrets_and_long_safe_lines_stay_bounded() {
    let mut nested = r#"{"password":"TEST-DEEP"}"#.to_string();
    for _ in 0..8 {
        nested = serde_json::to_string(&nested).unwrap();
    }
    let line = json!({"note": nested, "input_tokens": 123}).to_string();
    let redacted = sanitize_text(&line);
    assert!(!redacted.contains("TEST-DEEP"), "{redacted}");
    assert!(redacted.contains("\"input_tokens\":123"), "{redacted}");
    assert_eq!(diagnostic_text(&line), "[敏感字段已隐藏]");

    let long_safe = format!(
        "{{\"note\":\"{}\",\"safe\":\"KEEP-ME\",\"input_tokens\":123}}",
        "normal-text ".repeat(8000)
    );
    assert_eq!(sanitize_text(&long_safe), long_safe);
    assert_eq!(diagnostic_text(&long_safe), long_safe);
}

#[test]
fn request_summary_line_becomes_a_compact_entry() {
    let entry = parse_log_line(
        &json!({
            "time": "2026-11-20T10:00:00+08:00",
            "service": "chat2api",
            "event": "request_summary",
            "request_id": "req-1",
            "protocol": "chat",
            "final": "502",
            "tries": 3,
        })
        .to_string(),
    );
    assert_eq!(
        entry,
        LogEntry {
            at: Some(at("2026-11-20T10:00:00+08:00")),
            level: "error".to_string(),
            text: "request_summary req-1 chat final=502 tries=3".to_string(),
        }
    );
}

#[test]
fn malformed_line_is_kept_raw_not_dropped() {
    let entry = parse_log_line("not json at all");
    assert_eq!(
        entry,
        LogEntry {
            at: None,
            level: "raw".to_string(),
            text: "not json at all".to_string(),
        }
    );
}

#[test]
fn json_log_secrets_are_redacted_without_removing_safe_fields() {
    const REQUEST_ID: &str = "f314e7d8c7526367baec95ac155b6406";

    let dir = TempDir::new("logs-json-secrets");
    let path = dir.path().join("gateway.log");
    let line = json!({
        "time": "2026-11-20T10:00:00+08:00",
        "level": "warn",
        "event": "upstream_retry",
        "request_id": REQUEST_ID,
        "input_tokens": 123,
        "output_tokens": 45,
        "safe": "KEEP-ME",
        "password": "first\"TEST-QUOTE",
        "authorization": "first,TEST-COMMA",
        "secret": {"nested": "TEST-SUB"},
        "api_key": ["TEST-ARR", "TEST-ARR2"]
    })
    .to_string();
    let entry = parse_log_line(&line);
    assert!(!entry.text.contains("TEST-"), "{}", entry.text);
    for safe in [
        format!("\"request_id\":\"{REQUEST_ID}\""),
        "\"input_tokens\":123".to_string(),
        "\"output_tokens\":45".to_string(),
        "\"safe\":\"KEEP-ME\"".to_string(),
    ] {
        assert!(entry.text.contains(&safe), "missing {safe}: {}", entry.text);
    }

    std::fs::write(&path, format!("{line}\n")).unwrap();
    let related = read_request_logs(&path, Some(REQUEST_ID), 0);
    assert_eq!(related.lines.len(), 1, "{}", related.message);
    let detail = &related.lines[0];
    assert!(!detail.contains("TEST-"), "{detail}");
    for safe in [
        "KEEP-ME",
        REQUEST_ID,
        "input_tokens\":123",
        "output_tokens\":45",
    ] {
        assert!(detail.contains(safe), "missing {safe}: {detail}");
    }
    assert_eq!(diagnostic_text(&entry.text), "[敏感字段已隐藏]");
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("{line}\n"),
        "redaction must never rewrite the service log"
    );

    let safe_line = r#"{"event":"request_start","request_id":"f314e7d8c7526367baec95ac155b6406","safe":"KEEP-ME","input_tokens":123}"#;
    assert_eq!(sanitize_text(safe_line), safe_line);
}

#[test]
fn encoded_duplicate_and_truncated_json_secrets_do_not_leak() {
    let raw = r#"{"PASS\u0077ORD":"TEST-ENCODED","password":"TEST-FIRST","password":{"nested":["TEST-DUP"]},"authorization":"first,TEST-AUTH","safe":"KEEP-ME","input_tokens":9,"secret":"TEST-TRUNCATED"#;
    let redacted = sanitize_text(raw);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    for safe in ["\"safe\":\"KEEP-ME\"", "\"input_tokens\":9", "[redacted]"] {
        assert!(redacted.contains(safe), "missing {safe}: {redacted}");
    }

    let malformed = r#"prefix authorization="first,TEST-AUTH" password={"nested":"TEST-OBJ"} tail"#;
    let redacted = sanitize_text(malformed);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("prefix"), "{redacted}");
    assert!(redacted.contains("tail"), "{redacted}");
    assert_eq!(diagnostic_text(malformed), "[敏感字段已隐藏]");

    let truncated_serialized = r#"{"request_id":"b314e7d8c7526367baec95ac155b6406","note":"{\"password\":\"first,TEST-SERIALIZED-TRUNC"#;
    let redacted = sanitize_text(truncated_serialized);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(
        redacted.contains("\"request_id\":\"b314e7d8c7526367baec95ac155b6406\""),
        "{redacted}"
    );
}

#[test]
fn serialized_secret_records_inside_json_strings_do_not_leak() {
    const REQUEST_ID: &str = "a314e7d8c7526367baec95ac155b6406";
    let embedded = [
        r#"{"password":"first,TEST-JSON"}"#,
        r#"{"authorization":"first,\"TEST-AUTH\""}"#,
        r#"{"token":"first TEST-TOKEN"}"#,
        r#"{"client_secret":"first\\TEST-SECRET"}"#,
        r#"{"p\u0061ssword":"TEST-ENCODED"}"#,
        r#"password="first,TEST-TEXT""#,
        r#"{"nested":"{\"password\":\"TEST-NESTED\"}"}"#,
    ];
    let dir = TempDir::new("logs-serialized-secrets");
    let path = dir.path().join("gateway.log");
    let mut file = String::new();

    for (index, note) in embedded.iter().enumerate() {
        let line = json!({
            "request_id": REQUEST_ID,
            "input_tokens": 123,
            "note": note,
            "output_tokens": 45,
            "ok": "KEEP-ME"
        })
        .to_string();
        let redacted = sanitize_text(&line);
        assert!(!redacted.contains("TEST-"), "case {index}: {redacted}");
        assert!(
            !diagnostic_text(&line).contains("TEST-"),
            "diagnostic case {index}: {}",
            diagnostic_text(&line)
        );
        for safe in [
            format!("\"request_id\":\"{REQUEST_ID}\""),
            "\"input_tokens\":123".to_string(),
            "\"output_tokens\":45".to_string(),
            "\"ok\":\"KEEP-ME\"".to_string(),
        ] {
            assert!(
                redacted.contains(&safe),
                "case {index} missing {safe}: {redacted}"
            );
        }
        assert_eq!(parse_log_line(&line).text, redacted, "case {index}");
        file.push_str(&line);
        file.push('\n');
    }

    std::fs::write(&path, &file).unwrap();
    let related = read_request_logs(&path, Some(REQUEST_ID), 0);
    assert_eq!(related.lines.len(), embedded.len(), "{}", related.message);
    for (index, detail) in related.lines.iter().enumerate() {
        assert!(!detail.contains("TEST-"), "case {index}: {detail}");
        for safe in [
            REQUEST_ID,
            "KEEP-ME",
            "input_tokens\":123",
            "output_tokens\":45",
        ] {
            assert!(
                detail.contains(safe),
                "case {index} missing {safe}: {detail}"
            );
        }
    }

    let multiple = json!({
        "first": r#"{"password":"TEST-FIRST"}"#,
        "second": r#"authorization="first,TEST-SECOND""#,
        "safe": "KEEP-ME",
        "input_tokens": 123
    })
    .to_string();
    let redacted = sanitize_text(&multiple);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("\"safe\":\"KEEP-ME\""), "{redacted}");
    assert!(redacted.contains("\"input_tokens\":123"), "{redacted}");

    let safe_escaped = r#"{"note":"path C:\\tmp\\safe and quote \"ok\"","input_tokens":123}"#;
    assert_eq!(sanitize_text(safe_escaped), safe_escaped);
    assert_eq!(diagnostic_text(safe_escaped), safe_escaped);

    let safe_token_stats =
        r#"{"note":"{\"input_tokens\":123,\"output_tokens\":45}","safe":"KEEP-ME"}"#;
    assert_eq!(sanitize_text(safe_token_stats), safe_token_stats);

    let safe_unicode = r#"{"note":"\u4f60\u597d","input_tokens":123}"#;
    assert_eq!(sanitize_text(safe_unicode), safe_unicode);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), file);
}

#[test]
fn inline_authorization_containers_are_redacted_to_their_full_boundary() {
    let raw = r#"KEEP-ME authorization={"x":["TEST-1","TEST-2"]} TAIL-ME"#;
    let redacted = sanitize_text(raw);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("TAIL-ME"), "{redacted}");
    assert!(redacted.contains("authorization=[redacted]"), "{redacted}");
    assert_eq!(diagnostic_text(raw), "[敏感字段已隐藏]");

    let quoted = r#"KEEP-ME authorization="Bearer sk-abc123" TAIL-ME"#;
    let redacted = sanitize_text(quoted);
    assert!(!redacted.contains("abc123"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("TAIL-ME"), "{redacted}");
    assert_eq!(diagnostic_text(quoted), "[敏感字段已隐藏]");
}

#[test]
fn json_whitespace_around_secret_keys_does_not_skip_redaction() {
    let raw = "{ \"password\":\r\n \"TEST-Q\", \"safe\":\"KEEP-ME\", \"input_tokens\":123 }";
    let redacted = sanitize_text(raw);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("input_tokens\":123"), "{redacted}");
    assert!(redacted.contains("[redacted]"), "{redacted}");
    assert_eq!(diagnostic_text(raw), "[敏感字段已隐藏]");
    let entry = parse_log_line(raw);
    assert!(!entry.text.contains("TEST-"), "{}", entry.text);
    assert!(entry.text.contains("KEEP-ME"), "{}", entry.text);
    assert!(entry.text.contains("input_tokens\":123"), "{}", entry.text);

    let encoded_key = "{ \"p\\u0061ssword\" \r\n : \n \"TEST-ENCODED\", \"output_tokens\":45 }";
    let redacted = sanitize_text(encoded_key);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("output_tokens\":45"), "{redacted}");
    assert!(!diagnostic_text(encoded_key).contains("TEST-"));

    let inline = "password=\r\nTAIL-ME";
    assert!(sanitize_text(inline).contains("TAIL-ME"));
}

#[test]
fn unquoted_bearer_and_single_quoted_containers_do_not_leak() {
    let json_bearer = r#"{"request_id":"c314e7d8c7526367baec95ac155b6406","authorization": Bearer TEST-JSON-BEARER, "safe":"KEEP-ME","input_tokens":123}"#;
    let redacted = sanitize_text(json_bearer);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(
        redacted.contains("\"request_id\":\"c314e7d8c7526367baec95ac155b6406\""),
        "{redacted}"
    );
    assert!(redacted.contains("\"safe\":\"KEEP-ME\""), "{redacted}");
    assert!(redacted.contains("\"input_tokens\":123"), "{redacted}");
    assert!(!diagnostic_text(json_bearer).contains("TEST-"));

    let serialized_bearer = r#"{"request_id":"c314e7d8c7526367baec95ac155b6406","note":"{\"authorization\": Bearer TEST-SERIALIZED,\"safe\":\"KEEP-ME\"}","input_tokens":123}"#;
    let redacted = sanitize_text(serialized_bearer);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("input_tokens\":123"), "{redacted}");

    let inline_bearer = r#"KEEP-ME password=Bearer TEST-INLINE, safe=KEEP"#;
    let redacted = sanitize_text(inline_bearer);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("safe=KEEP"), "{redacted}");

    let auth_quoted_bearer = r#"KEEP-ME authorization=Bearer "first,TEST-QUOTED" TAIL-ME"#;
    let redacted = sanitize_text(auth_quoted_bearer);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("TAIL-ME"), "{redacted}");

    let auth_quoted_basic = r#"KEEP-ME authorization=Basic "first,TEST-BASIC" TAIL-ME"#;
    let redacted = sanitize_text(auth_quoted_basic);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("TAIL-ME"), "{redacted}");

    let json_quoted_basic = r#"{"request_id":"c314e7d8c7526367baec95ac155b6406","authorization": Basic "first,TEST-JSON-BASIC", "safe":"KEEP-ME","input_tokens":123}"#;
    let redacted = sanitize_text(json_quoted_basic);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(
        redacted.contains("\"request_id\":\"c314e7d8c7526367baec95ac155b6406\""),
        "{redacted}"
    );
    assert!(redacted.contains("\"safe\":\"KEEP-ME\""), "{redacted}");
    assert!(redacted.contains("\"input_tokens\":123"), "{redacted}");

    let single_quoted_inline = r#"KEEP-ME password={'nested':'TEST}LEAK'} TAIL-ME"#;
    let redacted = sanitize_text(single_quoted_inline);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(!redacted.contains("LEAK"), "{redacted}");
    assert!(redacted.contains("KEEP-ME"), "{redacted}");
    assert!(redacted.contains("TAIL-ME"), "{redacted}");

    let single_quoted_json = r#"{"request_id":"c314e7d8c7526367baec95ac155b6406","password": {'nested':'TEST}LEAK'}, "safe":"KEEP-ME","input_tokens":123}"#;
    let redacted = sanitize_text(single_quoted_json);
    assert!(!redacted.contains("TEST-"), "{redacted}");
    assert!(!redacted.contains("LEAK"), "{redacted}");
    assert!(redacted.contains("\"safe\":\"KEEP-ME\""), "{redacted}");
    assert!(redacted.contains("\"input_tokens\":123"), "{redacted}");
}

#[test]
fn a_line_without_a_time_keeps_none_instead_of_zero() {
    let entry = parse_log_line(&json!({"event": "start", "port": 7999}).to_string());
    assert_eq!(entry.at, None);
    assert_eq!(entry.level, "info");
    assert!(entry.text.contains("\"event\":\"start\""), "{}", entry.text);
}

#[test]
fn missing_file_is_a_legal_empty_log_not_a_failure() {
    let dir = TempDir::new("logs-missing");
    let view = read_log_file(&dir.path().join("gateway.log"));
    assert_eq!(
        view,
        LogsView::Loaded(Vec::new()),
        "a fresh instance has no gateway.log until a request finally fails"
    );
    let (status, tone) = logs_status(&view);
    assert_eq!(tone, Tone::Warn);
    assert!(status.contains("暂无日志"), "{status}");
}

#[test]
fn an_unreadable_path_is_a_failure_not_an_empty_log() {
    let dir = TempDir::new("logs-unreadable");
    let view = read_log_file(dir.path());
    match &view {
        LogsView::Failed(reason) => {
            assert!(reason.contains("logs-unreadable"), "{reason}");
        }
        other => panic!("a directory must be a read failure, got {other:?}"),
    }
    let (status, tone) = logs_status(&view);
    assert_eq!(tone, Tone::Bad);
    assert!(status.contains("日志读取失败"), "{status}");
}

#[test]
fn an_empty_file_is_a_legal_empty_log() {
    let dir = TempDir::new("logs-empty");
    let path = dir.path().join("gateway.log");
    std::fs::write(&path, "").unwrap();
    let view = read_log_file(&path);
    assert_eq!(view, LogsView::Loaded(Vec::new()));
    let (status, tone) = logs_status(&view);
    assert_eq!(tone, Tone::Warn);
    assert!(status.contains("暂无日志"), "{status}");
}

#[test]
fn the_tail_keeps_only_the_newest_400_lines() {
    let dir = TempDir::new("logs-tail");
    let path = dir.path().join("gateway.log");
    let text = (1..=500)
        .map(|index| format!("{{\"event\":\"line-{index}\"}}"))
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&path, text).unwrap();
    let view = read_log_file(&path);
    let rows = match &view {
        LogsView::Loaded(rows) => rows,
        other => panic!("expected loaded logs, got {other:?}"),
    };
    assert_eq!(rows.len(), 400);
    assert!(rows[0].text.contains("line-101"), "{}", rows[0].text);
    assert!(rows[399].text.contains("line-500"), "{}", rows[399].text);
}

#[test]
fn loaded_rows_are_reported_as_instance_logs() {
    let view = LogsView::Loaded(vec![LogEntry {
        at: Some(at("2026-11-20T10:00:00+08:00")),
        level: "info".to_string(),
        text: "start".to_string(),
    }]);
    let (status, tone) = logs_status(&view);
    assert_eq!(tone, Tone::Good);
    assert!(status.contains("最近 1 条"), "{status}");
    assert!(
        !status.contains("实时"),
        "the Tag already names the layer: {status}"
    );
}
