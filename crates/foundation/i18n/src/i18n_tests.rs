use std::sync::Arc;

use ahash::AHashSet;

use crate::{
    I18n, I18nError, Locale, StaticEntry, StaticTemplate, StaticTemplatePart, Translate, t,
};

#[test]
fn locale_traits_and_parsing() {
    assert_eq!(Locale::default(), Locale::En);
    assert_eq!(Locale::ALL, [Locale::En, Locale::ZhCn]);
    assert_eq!(Locale::En.as_str(), "en");
    assert_eq!(Locale::ZhCn.as_str(), "zh-CN");
    assert_eq!(Locale::En.index(), 0);
    assert_eq!(Locale::ZhCn.index(), 1);
    assert_eq!(Locale::from_u8(0), Locale::En);
    assert_eq!(Locale::from_u8(1), Locale::ZhCn);
    assert_eq!(Locale::from_u8(99), Locale::En);
    assert_eq!(Locale::parse("en"), Some(Locale::En));
    assert_eq!(Locale::parse("EN"), Some(Locale::En));
    assert_eq!(Locale::parse("zh-CN"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("ZH-cn"), Some(Locale::ZhCn));
    assert_eq!(Locale::parse("fr"), None);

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
    fn clone_generic<T: Clone>(v: &T) -> T {
        v.clone()
    }
    let cloned = clone_generic(&Locale::ZhCn);
    assert_eq!(cloned, Locale::ZhCn);
    assert_eq!(format!("{:?}", Locale::En), "En");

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
fn catalog_translation_interpolation_and_escaping() {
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

    let i18n = Arc::new(I18n::from_yaml(en, zh).unwrap());
    assert!(!format!("{i18n:?}").is_empty());

    assert_eq!(i18n.text(Locale::En, "common.ok").as_str(), "OK");
    assert_eq!(i18n.text(Locale::ZhCn, "common.ok").as_str(), "确定");
    assert_eq!(i18n.text(Locale::En, "missing.key").as_str(), "missing.key");
    assert_eq!(i18n.try_text(Locale::En, "missing.key"), None);
    assert_eq!(
        i18n.text(Locale::En, "common.percent").as_str(),
        "100% literal"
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
    assert_eq!(i18n.keys(Locale::En).len(), 6);

    let tr = Translate::new(Arc::clone(&i18n), Locale::En);
    let tr2 = tr.clone();
    assert!(!format!("{tr:?}").is_empty());
    assert!(Arc::ptr_eq(tr.catalog(), &i18n));
    assert_eq!(tr.locale(), Locale::En);
    assert!(!tr.set_locale(Locale::En));
    assert_eq!(t!(tr, "common.ok").as_str(), "OK");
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
    assert_eq!(tr2.locale(), Locale::ZhCn);
    assert_eq!(t!(tr2, "common.ok").as_str(), "确定");
    assert_eq!(
        t!(tr2, "common.escaped", name = "终端").as_str(),
        "原样 %{name} 与 终端！"
    );
}

#[test]
fn error_variants_are_fully_covered() {
    let err = I18n::from_yaml("a: [unclosed", "a: b").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidYaml {
            locale: Locale::En,
            ..
        }
    ));
    assert!(!err.to_string().is_empty());
    assert!(!format!("{err:?}").is_empty());

    let err = I18n::from_yaml("a: b", "a: [unclosed").unwrap_err();
    assert!(matches!(
        err,
        I18nError::InvalidYaml {
            locale: Locale::ZhCn,
            ..
        }
    ));

    let err = I18n::from_yaml("\"just a string\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::RootNotMapping { .. }));
    assert!(!err.to_string().is_empty());

    let err = I18n::from_yaml("\" \": \"v\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::EmptyKey { .. }));
    assert!(!err.to_string().is_empty());

    let dup = "\"a.b\": \"1\"\na:\n  b: \"2\"\n";
    let err = I18n::from_yaml(dup, "a: b").unwrap_err();
    assert!(matches!(err, I18nError::DuplicateKey { .. }));
    assert!(!err.to_string().is_empty());

    let err = I18n::from_yaml("a: [1, 2]", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::InvalidYaml { .. }));
    assert!(!err.to_string().is_empty());

    let err = I18n::from_yaml("a: \"hello %{name\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::UnclosedPlaceholder { .. }));
    assert!(!err.to_string().is_empty());

    let err = I18n::from_yaml("a: \"hello %{}\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::EmptyPlaceholder { .. }));
    assert!(!err.to_string().is_empty());

    let err = I18n::from_yaml("a: \"hello %{bad name}\"", "a: b").unwrap_err();
    assert!(matches!(err, I18nError::InvalidPlaceholder { .. }));
    assert!(!err.to_string().is_empty());

    let nested_err = I18n::from_yaml("outer:\n  inner: \"%{bad!}\"", "a: b").unwrap_err();
    assert!(matches!(nested_err, I18nError::InvalidPlaceholder { .. }));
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
    assert!(!format!("{i18n:?}").is_empty());
    assert_eq!(EN_STATIC[0].template, EN_STATIC[0].template);
    assert_ne!(EN_STATIC[0].template, EN_STATIC[1].template);
    assert_eq!(
        StaticTemplatePart::Literal("a"),
        StaticTemplatePart::Literal("a")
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
