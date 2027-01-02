mod agents;
mod home;
mod settings;
mod terminal;
mod updates;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_updater::Builder::new().build())
        .setup(|app| {
            if updates::core::initialize(app.handle()).is_err() {
                eprintln!("Could not prepare the bundled Stata Bridge Core.");
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            home::home_action,
            settings::active_stata,
            agents::preview_agent,
            agents::apply_agent,
            agents::cli::run_agent,
            agents::cli::open_agent_help,
            settings::get_configuration,
            settings::discover_stata,
            settings::select_stata,
            updates::check_desktop_update,
            updates::open_releases,
            updates::core::core_version,
            updates::core::agent_command,
            updates::external::external_installs,
            updates::external::update_external,
            updates::core::check_core_update,
            updates::install_update,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Stata Bridge Desktop");
}
