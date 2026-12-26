use stata_bridge::config::StataBridgeConfig;

#[test]
fn test_default_config() {
    let config = StataBridgeConfig::default();

    assert!(config.stata_path.is_none());
}

#[test]
fn test_config_path() {
    let path = StataBridgeConfig::config_path().unwrap();

    assert!(path.is_absolute());
    assert_eq!(path.file_name().unwrap(), "config.toml");
}

#[test]
fn test_config_serialization() {
    let config = StataBridgeConfig {
        stata_path: Some("/test/stata".into()),
    };

    let content = toml::to_string_pretty(&config).unwrap();

    assert!(content.contains("stata_path"));
    assert!(content.contains("/test/stata"));
}

#[test]
fn test_config_deserialization() {
    let content = r#"
stata_path = "/test/stata"
"#;

    let config: StataBridgeConfig = toml::from_str(content).unwrap();

    assert_eq!(
        config.stata_path.unwrap(),
        std::path::PathBuf::from("/test/stata")
    );
}

#[test]
fn test_empty_config() {
    let config: StataBridgeConfig = toml::from_str("").unwrap();

    assert!(config.stata_path.is_none());
}

#[test]
fn test_invalid_config() {
    let content = "stata_path = [";

    let result = toml::from_str::<StataBridgeConfig>(content);

    assert!(result.is_err());
}

#[test]
fn test_config_roundtrip() {
    let original = StataBridgeConfig {
        stata_path: Some("/test/stata".into()),
    };

    let content = toml::to_string_pretty(&original).unwrap();

    let restored: StataBridgeConfig = toml::from_str(&content).unwrap();

    assert_eq!(original.stata_path, restored.stata_path);
}
