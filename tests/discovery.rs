use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};
use stata_bridge::discovery::{StataEdition, StataInstallation};
use std::path::PathBuf;

#[test]
#[ignore = "Requires a local Stata installation"]
fn test_discover_installations() {
    let discovery = StataDiscovery;
    let installations = discovery.discover();

    // Ensure at least one installation is discovered.
    assert!(!installations.is_empty(), "No Stata installations found");

    // Print all discovered installations.
    for installation in &installations {
        println!("{:#?}", installation);
    }

    println!("Found {} Stata installation(s)", installations.len());
}

fn mock_installation(version: &str, edition: StataEdition, has_library: bool) -> StataInstallation {
    StataInstallation {
        version: version.to_string(),
        edition,
        entry_path: PathBuf::from("/mock/stata/stata"),
        install_dir: PathBuf::from("/mock/stata"),
        executable: PathBuf::from("/mock/stata/stata"),
        library: has_library.then(|| std::env::current_exe().unwrap()),
        license: None,
    }
}

#[test]
fn test_auto_select_prefers_newer_version() {
    let discovery = StataDiscovery;

    let installations = vec![
        mock_installation("18", StataEdition::MP, true),
        mock_installation("19", StataEdition::SE, true),
    ];

    let selected = discovery.auto_select_installation(&installations).unwrap();

    assert_eq!(selected.version, "19");
    assert_eq!(selected.edition, StataEdition::SE);
}

#[test]
fn test_auto_select_prefers_higher_edition() {
    let discovery = StataDiscovery;
    let installations = vec![
        mock_installation("19", StataEdition::SE, true),
        mock_installation("19", StataEdition::MP, true),
    ];

    let selected = discovery.auto_select_installation(&installations).unwrap();

    assert_eq!(selected.edition, StataEdition::MP);
}

#[test]
fn test_auto_select_compares_numeric_versions() {
    let discovery = StataDiscovery;
    let installations = vec![
        mock_installation("19.9", StataEdition::MP, true),
        mock_installation("19.10", StataEdition::MP, true),
    ];

    let selected = discovery.auto_select_installation(&installations).unwrap();

    assert_eq!(selected.version, "19.10");
}

#[test]
fn test_auto_select_skips_missing_library() {
    let discovery = StataDiscovery;
    let installations = vec![
        mock_installation("19", StataEdition::MP, false),
        mock_installation("18", StataEdition::SE, true),
    ];

    let selected = discovery.auto_select_installation(&installations).unwrap();

    assert_eq!(selected.version, "18");
}

#[test]
fn test_auto_select_without_valid_library() {
    let discovery = StataDiscovery;
    let installations = vec![
        mock_installation("19", StataEdition::MP, false),
        mock_installation("18", StataEdition::SE, false),
    ];

    assert!(discovery.auto_select_installation(&installations).is_none());
}

#[test]
fn test_auto_select_empty_installations() {
    let discovery = StataDiscovery;

    assert!(discovery.auto_select_installation(&[]).is_none());
}
