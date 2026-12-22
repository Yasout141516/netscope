// `build.rs` includes this file, so it holds nothing but the lists.

/// Every app command, by its Rust name. `build.rs` declares each one in the
/// app's ACL manifest, which makes Tauri generate `allow-<command>` and
/// `deny-<command>` permissions (with `_` written as `-`). A window can call a
/// command only when its capability file grants that permission.
pub const APP_COMMANDS: &[&str] = &[
    "get_overview",
    "get_monitor_week",
    "get_settings",
    "get_status",
    "set_theme",
    "set_density",
    "set_isp_name",
    "get_isp_report",
    "get_inventory",
    "export_isp_pdf",
    "export_inventory_pdf",
    "export_inventory_csv",
    "get_print_job",
    "print_ready",
    "set_network_profile",
    "run_diagnosis",
    "get_incident_diagnosis",
    "list_incidents",
    "list_devices",
    "scan_devices",
    "identify_device",
    "rename_device",
    "set_device_known",
    "merge_devices",
    "get_wifi",
    "scan_wifi",
    "open_location_settings",
    "get_security",
    "get_security_badge",
    "run_security_check",
    "set_finding_status",
    "open_router_page",
];

/// Registered in debug builds only. Still declared and granted to `main` in
/// every build: a release capability can't name a permission its manifest
/// lacks, and a permission for a command that isn't registered opens nothing.
pub const DEBUG_ONLY_COMMANDS: &[&str] = &["debug_panic_monitor"];
