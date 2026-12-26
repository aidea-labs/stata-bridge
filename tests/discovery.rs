use stata_bridge::discovery::{DiscoveryTrait, StataDiscovery};

#[test]
#[ignore = "Requires a local Stata installation"]
fn test_discover_installations() {
    let discovery = StataDiscovery;
    let installations = discovery.discover();

    // Ensure at least one installation is discovered.
    assert!(
        !installations.is_empty(),
        "No Stata installations found"
    );

    // Print all discovered installations.
    for installation in &installations {
        println!("{:#?}", installation);
    }

    println!(
        "Found {} Stata installation(s)",
        installations.len()
    );
}
