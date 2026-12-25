use stata_bridge::discovery::{
    DiscoveryTrait,
    StataDiscovery,
};
use stata_bridge::runtime::StataRuntime;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    // Load environment variables.
    dotenvy::dotenv().ok();

    // Discover the Stata installation.
    let installation = StataDiscovery
        .load_from_env()
        .ok_or("Stata installation not found")?;

    // Create and initialize the native runtime.
    let mut runtime = unsafe {
        StataRuntime::new(installation)?
    };

    unsafe {
        runtime.initialize()?;
    }

    // TODO: Implement the worker request-processing loop.

    // Shut down the native runtime.
    unsafe {
        runtime.shutdown()?;
    }

    Ok(())
}
