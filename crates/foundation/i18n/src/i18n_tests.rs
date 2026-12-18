use std::{
    collections::BTreeSet,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
};

use ahash::AHashSet;
use proptest::prelude::*;

use crate::{
    catalog::{I18n, StaticEntry},
    error::I18nError,
    locale::Locale,
    t,
    template::{StaticTemplate, StaticTemplatePart, Template},
    translate::Translate,
};

#[test]
fn locale_default_metadata_and_u8_mapping() {
    assert_eq!(Locale::default(), Locale::En);
    assert_eq!(Locale::ALL, [Locale::En, Locale::ZhCn]);
    assert_eq!(Locale::En.as_str(), "en");
    assert_eq!(Locale::ZhCn.as_str(), "zh-CN");
    assert_eq!(Locale::En.index(), 0);
    assert_eq!(Locale::ZhCn.index(), 1);
    assert_eq!(Locale::from_u8(0), Locale::En);
    assert_eq!(Locale::from_u8(1), Locale::ZhCn);
    assert_eq!(Locale::from_u8(99), Locale::En);
}

#[test]
fn locale_parse_hash_ord_and_serde_roundtrip() {
    assert_eq!(Locale::parse("en"), Some(Locale::En));
    assert_eq!(Locale::parse("EN"), Some(Locale::En));
    assert_eq!(Locale::parse("zh-CN"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("ZH-cn"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("fr"), None);
    assert_eq!(Locale::parse(""), None);

    let mut set = AHashSet::new();
    set.insert(Locale::En);
    set.insert(Locale::ZhCn);
    assert_eq!(set.len(), 2);
    assert!(Locale::En < Locale::ZhCn);
    assert_eq!(Locale::En.cmp(&Locale::ZhCn), std::cmp::Ordering::Less);
    assert_eq!(
        Locale::En.partial_cmp(&Locale::ZhCn),
        Some(std::cmp::Ordering::Less)
    );

    let json_en = serde_json::to_string(&Locale::En).unwrap();
    let json_zh = serde_json::to_string(&Locale::ZhCn).unwrap();
    assert_eq!(json_en, "\"en\"");
    assert_eq!(json_zh, "\"zh-CN\"");
    assert_eq!(
        serde_json::from_str::<Locale>(&json_en).unwrap(),
        Locale::En
    );
    assert_eq!(
        serde_json::from_str::<Locale>(&json_zh).unwrap(),
        Locale::ZhCn
    );
    assert!(serde_json::from_str::<Locale>("\"jp\"").is_err());
}

#[test]
fn yaml_catalog_lookup_fallback_interpolation_and_escaping() {
    let en = r#"
common:
  ok: "OK"
  percent: "100% literal"
  escaped: "Literal %%{name} and %{name}!"
  repeated: "%{a}-%{b}-%{a}"
  trailing: "%{head} tail"
  only_param: "%{only}"
"#;
    let zh = r#"
common:
  ok: "确定"
  percent: "100% 原样"
  escaped: "原样 %%{name} 与 %{name}！"
  repeated: "%{a}-%{b}-%{a}"
  trailing: "%{head} 结尾"
  only_param: "%{only}"
"#;

    let i18n = I18n::from_yaml(en, zh).unwrap();

    assert_eq!(i18n.text(Locale::En, "common.ok").as_str(), "OK");
    assert_eq!(i18n.text(Locale::ZhCn, "common.ok").as_str(), "确定");
    assert_eq!(i18n.text(Locale::En, "missing.key").as_str(), "missing.key");
    assert_eq!(i18n.try_text(Locale::En, "missing.key"), None);
    assert_eq!(
        i18n.text(Locale::En, "common.percent").as_str(),
        "100% literal"
    );
    assert_eq!(
        i18n.text(Locale::ZhCn, "common.percent").as_str(),
        "100% 原样"
    );
    assert_eq!(
        i18n.text(Locale::En, "common.escaped").as_str(),
        "Literal %{name} and !"
    );
    assert_eq!(
        i18n.format(Locale::En, "common.ok", &[("x", &1)]).as_str(),
        "OK"
    );
    assert_eq!(
        i18n.format(Locale::En, "missing.key", &[("x", &1)])
            .as_str(),
        "missing.key"
    );
    assert_eq!(
        i18n.try_format(Locale::En, "missing.key", &[("x", &1)]),
        None
    );

    assert_eq!(i18n.placeholders(Locale::En, "common.ok"), Some(Vec::new()));
    assert_eq!(
        i18n.placeholders(Locale::En, "common.repeated")
            .unwrap()
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        vec!["a", "b"]
    );
    assert_eq!(i18n.placeholders(Locale::En, "missing"), None);
    assert_eq!(
        i18n.keys(Locale::En)
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>(),
        vec![
            "common.escaped",
            "common.ok",
            "common.only_param",
            "common.percent",
            "common.repeated",
            "common.trailing",
        ]
    );
}

#[test]
fn template_parse_error_variants_and_display_messages() {
    let err = I18n::from_yaml("a: [unclosed", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidYaml {
            locale: Locale::En,
            ..
        }
    ));
    assert!(err.to_string().contains("invalid yaml for locale En"));

    let err = I18n::from_yaml("a: b", "a: [unclosed").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidYaml {
            locale: Locale::ZhCn,
            ..
        }
    ));
    assert!(err.to_string().contains("invalid yaml for locale ZhCn"));

    let err = I18n::from_yaml("\"just a string\"", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::RootNotMapping { locale: Locale::En }
    ));
    assert!(err.to_string().contains("must be a mapping"));

    let err = I18n::from_yaml("\" \": \"v\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::EmptyKey { locale: Locale::En }));
    assert!(err.to_string().contains("empty translation key"));

    let dup = "\"a.b\": \"1\"\na:\n  b: \"2\"\n";
    let err = I18n::from_yaml(dup, "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::DuplicateKey {
            locale: Locale::En,
            ref key,
        } if key.as_str() == "a.b"
    ));
    assert!(err.to_string().contains("a.b"));

    let err = I18n::from_yaml("a: [1, 2]", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidYaml {
            locale: Locale::En,
            ..
        }
    ));

    let err = I18n::from_yaml("a: \"hello %{name\"", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::UnclosedPlaceholder { ref key } if key.as_str() == "a"
    ));
    assert!(err.to_string().contains("unclosed placeholder"));
    assert!(err.to_string().contains("`a`"));

    let err = I18n::from_yaml("a: \"hello %{}\"", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::EmptyPlaceholder { ref key } if key.as_str() == "a"
    ));
    assert!(err.to_string().contains("empty placeholder"));
    assert!(err.to_string().contains("`a`"));

    let err = I18n::from_yaml("a: \"hello %{bad name}\"", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidPlaceholder {
            ref key,
            ref name,
        } if key.as_str() == "a" && name.as_str() == "bad name"
    ));
    assert!(err.to_string().contains("bad name"));

    let nested_err = I18n::from_yaml("outer:\n  inner: \"%{bad!}\"", "a: b").unwrap_err();
    assert!(matches!(
        nested_err,
        I18nError::InvalidPlaceholder {
            ref key,
            ref name,
        } if key.as_str() == "outer.inner" && name.as_str() == "bad!"
    ));
}

#[test]
fn static_catalog_covers_lookup_interpolation_and_introspection() {
    const EN_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "common.greeting",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("Hello "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(" ("),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(", "),
                    StaticTemplatePart::Param("count"),
                    StaticTemplatePart::Literal(")"),
                ],
                min_len: 11,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("OK"),
        },
    ];
    const ZH_STATIC: &[StaticEntry] = &[
        StaticEntry {
            key: "common.greeting",
            template: StaticTemplate::Interpolated {
                parts: &[
                    StaticTemplatePart::Literal("你好 "),
                    StaticTemplatePart::Param("name"),
                    StaticTemplatePart::Literal(" ("),
                    StaticTemplatePart::Param("count"),
                    StaticTemplatePart::Literal(")"),
                ],
                min_len: 10,
            },
        },
        StaticEntry {
            key: "common.ok",
            template: StaticTemplate::Static("确定"),
        },
    ];

    let i18n = I18n::from_static(EN_STATIC, ZH_STATIC);
    assert_eq!(EN_STATIC[0].template, EN_STATIC[0].template);
    assert_ne!(EN_STATIC[0].template, EN_STATIC[1].template);
    assert_eq!(
        StaticTemplatePart::Literal("a"),
        StaticTemplatePart::Literal("a")
    );
    assert_ne!(
        StaticTemplatePart::Literal("a"),
        StaticTemplatePart::Param("a")
    );
    assert_eq!(i18n.text(Locale::En, "common.ok").as_str(), "OK");
    assert_eq!(i18n.text(Locale::ZhCn, "common.ok").as_str(), "确定");
    assert_eq!(i18n.try_text(Locale::En, "missing.key"), None);
    assert_eq!(
        i18n.text(Locale::En, "common.greeting").as_str(),
        "Hello  (, )"
    );
    assert_eq!(
        i18n.format(Locale::En, "common.ok", &[("x", &1)]).as_str(),
        "OK"
    );
    assert_eq!(
        i18n.format(
            Locale::En,
            "common.greeting",
            &[("name", &"Kytrix"), ("count", &7)]
        )
        .as_str(),
        "Hello Kytrix (Kytrix, 7)"
    );
    assert_eq!(
        i18n.format(
            Locale::ZhCn,
            "common.greeting",
            &[("name", &"终端"), ("count", &3)]
        )
        .as_str(),
        "你好 终端 (3)"
    );
    assert_eq!(i18n.try_format(Locale::En, "missing", &[]), None);
    assert_eq!(
        i18n.keys(Locale::En)
            .iter()
            .map(|k| k.as_str())
            .collect::<Vec<_>>(),
        vec!["common.greeting", "common.ok"]
    );
    assert_eq!(i18n.placeholders(Locale::En, "common.ok"), Some(Vec::new()));
    assert_eq!(
        i18n.placeholders(Locale::En, "common.greeting")
            .unwrap()
            .iter()
            .map(|p| p.as_str())
            .collect::<Vec<_>>(),
        vec!["count", "name"]
    );
    assert_eq!(i18n.placeholders(Locale::En, "missing"), None);
}

#[test]
fn translate_atomic_locale_switching_and_macro_ergonomics() {
    let en = r#"
common:
  ok: "OK"
  escaped: "Literal %%{name} and %{name}!"
  repeated: "%{a}-%{b}-%{a}"
  trailing: "%{head} tail"
  only_param: "%{only}"
"#;
    let zh = r#"
common:
  ok: "确定"
  escaped: "原样 %%{name} 与 %{name}！"
  repeated: "%{a}-%{b}-%{a}"
  trailing: "%{head} 结尾"
  only_param: "%{only}"
"#;

    let i18n = Arc::new(I18n::from_yaml(en, zh).unwrap());
    let tr = Translate::new(Arc::clone(&i18n), Locale::En);
    let tr2 = tr.clone();

    assert!(Arc::ptr_eq(tr.catalog(), &i18n));
    assert_eq!(tr.locale(), Locale::En);
    assert!(!tr.set_locale(Locale::En));
    assert_eq!(t!(tr, "common.ok").as_str(), "OK");
    assert_eq!(t!(tr, "common.ok",).as_str(), "OK");
    assert_eq!(tr.try_text("common.ok").unwrap().as_str(), "OK");

    let name = "Kytrix";
    assert_eq!(
        t!(tr, "common.escaped", name).as_str(),
        "Literal %{name} and Kytrix!"
    );
    assert_eq!(
        t!(tr, "common.repeated", a = "X", b = 42, a = "Y").as_str(),
        "Y-42-Y"
    );
    assert_eq!(
        tr.try_format("common.trailing", &[("head", &"start")])
            .unwrap()
            .as_str(),
        "start tail"
    );
    assert_eq!(t!(tr, "common.only_param", only = "val").as_str(), "val");

    assert!(tr.set_locale(Locale::ZhCn));
    assert!(!tr.set_locale(Locale::ZhCn));
    assert_eq!(tr2.locale(), Locale::ZhCn);
    assert_eq!(t!(tr2, "common.ok").as_str(), "确定");
    assert_eq!(
        t!(tr2, "common.escaped", name = "终端").as_str(),
        "原样 %{name} 与 终端！"
    );
}

#[test]
fn translate_concurrent_readers_observe_consistent_locales() {
    const EN_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "msg.status",
        template: StaticTemplate::Interpolated {
            parts: &[
                StaticTemplatePart::Literal("EN:"),
                StaticTemplatePart::Param("code"),
            ],
            min_len: 3,
        },
    }];
    const ZH_STATIC: &[StaticEntry] = &[StaticEntry {
        key: "msg.status",
        template: StaticTemplate::Interpolated {
            parts: &[
                StaticTemplatePart::Literal("ZH:"),
                StaticTemplatePart::Param("code"),
            ],
            min_len: 3,
        },
    }];

    let catalog = Arc::new(I18n::from_static(EN_STATIC, ZH_STATIC));
    let writer = Translate::new(catalog, Locale::En);
    let stop = Arc::new(AtomicBool::new(false));

    let handles: Vec<_> = (0..4)
        .map(|tid| {
            let reader = writer.clone();
            let stop_flag = Arc::clone(&stop);
            thread::spawn(move || {
                let mut iterations = 0usize;
                while !stop_flag.load(Ordering::Acquire) || iterations < 200 {
                    let rendered = t!(reader, "msg.status", code = tid);
                    let expected_en = format!("EN:{tid}");
                    let expected_zh = format!("ZH:{tid}");
                    assert!(
                        rendered.as_str() == expected_en || rendered.as_str() == expected_zh,
                        "unexpected torn translation: {rendered}"
                    );
                    iterations += 1;
                }
            })
        })
        .collect();

    for step in 0..500 {
        let next = if step % 2 == 0 {
            Locale::ZhCn
        } else {
            Locale::En
        };
        writer.set_locale(next);
    }
    writer.set_locale(Locale::ZhCn);
    stop.store(true, Ordering::Release);

    for handle in handles {
        handle.join().unwrap();
    }
    assert_eq!(writer.locale(), Locale::ZhCn);
    assert_eq!(t!(writer, "msg.status", code = 9).as_str(), "ZH:9");
}

fn placeholder_name_strategy() -> impl Strategy<Value = String> {
    "[A-Za-z0-9_-]{1,12}"
}

fn safe_literal_strategy() -> impl Strategy<Value = String> {
    "[A-Za-z0-9 .,!?:;_/+-]{0,20}"
}

proptest! {
    #[test]
    fn proptest_locale_from_u8_and_parse(raw in any::<u8>(), code in ".*") {
        let expected = if raw == 1 { Locale::ZhCn } else { Locale::En };
        prop_assert_eq!(Locale::from_u8(raw), expected);

        let parsed = Locale::parse(&code);
        if code.eq_ignore_ascii_case("en") {
            prop_assert_eq!(parsed, Some(Locale::En));
        } else if code.eq_ignore_ascii_case("zh-cn") {
            prop_assert_eq!(parsed, Some(Locale::ZhCn));
        } else {
            prop_assert_eq!(parsed, None);
        }
    }

    #[test]
    fn proptest_template_interpolation_and_escaping(
        segments in prop::collection::vec(
            (safe_literal_strategy(), prop::option::of(placeholder_name_strategy()), any::<bool>()),
            1..6
        ),
        arg_values in prop::collection::vec("[A-Za-z0-9 _-]{0,16}", 1..6),
    ) {
        let mut raw = String::new();
        let mut expected_params = BTreeSet::new();
        let mut param_names_in_order = Vec::new();

        for (idx, (lit, maybe_param, escape_percent)) in segments.iter().enumerate() {
            raw.push_str(lit);
            if *escape_percent {
                raw.push_str("%%{esc}");
            }
            if let Some(param) = maybe_param {
                raw.push_str("%{");
                raw.push_str(param);
                raw.push('}');
                expected_params.insert(param.clone());
                param_names_in_order.push((idx, param.clone()));
            }
        }

        let tpl = Template::parse("prop.key", &raw).unwrap();
        let parsed_params: Vec<String> = tpl
            .param_names()
            .into_iter()
            .map(|s| s.to_string())
            .collect();
        let expected_sorted: Vec<String> = expected_params.iter().cloned().collect();
        prop_assert_eq!(parsed_params, expected_sorted);

        let mut arg_pairs: Vec<(String, String)> = Vec::new();
        for (idx, name) in expected_params.iter().enumerate() {
            let val = &arg_values[idx % arg_values.len()];
            arg_pairs.push((name.clone(), val.clone()));
        }
        let arg_refs: Vec<(&str, &dyn std::fmt::Display)> = arg_pairs
            .iter()
            .map(|(k, v)| (k.as_str(), v as &dyn std::fmt::Display))
            .collect();

        let rendered = tpl.render(&arg_refs);

        let mut expected_rendered = String::new();
        for (lit, maybe_param, escape_percent) in &segments {
            expected_rendered.push_str(lit);
            if *escape_percent {
                expected_rendered.push_str("%{esc}");
            }
            if let Some(param) = maybe_param
                && let Some((_, val)) = arg_pairs.iter().find(|(k, _)| k == param)
            {
                expected_rendered.push_str(val);
            }
        }

        prop_assert_eq!(rendered.as_str(), expected_rendered.as_str());
        let _ = param_names_in_order;
    }

    #[test]
    fn proptest_template_arg_override_and_missing_omission(
        first_a in "[A-Za-z0-9]{1,8}",
        last_a in "[A-Za-z0-9]{1,8}",
        val_b in any::<i32>(),
        extra_key in "[A-Za-z0-9]{1,8}",
    ) {
        let tpl = Template::parse("k", "%{a}:%{b}:%{missing}:%{a}").unwrap();
        let args: &[(&str, &dyn std::fmt::Display)] = &[
            ("a", &first_a),
            ("b", &val_b),
            ("extra", &extra_key),
            ("a", &last_a),
        ];
        let rendered = tpl.render(args);
        let expected = format!("{last_a}:{val_b}::{last_a}");
        prop_assert_eq!(rendered.as_str(), expected.as_str());
    }

    #[test]
    fn proptest_arbitrary_inputs_never_panic(raw_tpl in ".*", raw_yaml in ".*") {
        let _ = Template::parse("fuzz.key", &raw_tpl);
        let _ = I18n::from_yaml(&raw_yaml, "ok: \"ok\"");
    }
}
