mod settings;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            settings::get_configuration,
            settings::discover_stata,
            settings::select_stata,
        ])
        .run(tauri::generate_context!())
        .expect("failed to start Stata Bridge Desktop");
}
