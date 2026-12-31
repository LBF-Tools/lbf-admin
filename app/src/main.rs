// SPDX-License-Identifier: MIT
//! LBF Admin — event logs, services and scheduled tasks in one fast window.
#![windows_subsystem = "windows"]

mod events;
mod export;
mod gui;
mod tasks;

use lbf_core::{AppPaths, CommonSettings, ToolInfo, settings as cfg};

pub const TOOL: ToolInfo = ToolInfo { id: "admin", name: "LBF Admin", version: env!("CARGO_PKG_VERSION") };
const FTL: &[(&str, &str)] = &[("en", include_str!("../i18n/en/lbfadmin.ftl")), ("fa", include_str!("../i18n/fa/lbfadmin.ftl"))];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let paths = AppPaths::new(TOOL.id);
    let mut common: CommonSettings = cfg::load(&paths.common_file);
    if let Ok(l) = std::env::var("LBF_LANG") {
        common.language = Some(l);
    }
    match std::env::var("LBF_THEME").as_deref() {
        Ok("dark") => common.theme = lbf_core::ThemePref::Dark,
        Ok("light") => common.theme = lbf_core::ThemePref::Light,
        _ => {}
    }
    lbf_i18n::init(FTL, common.language.as_deref());
    lbf_core::crash::install(TOOL, &paths);
    let _com = lbf_win::com::ComGuard::sta();
    lbf_ui::init(common.theme);
    let view = args.iter().find_map(|a| a.strip_prefix("--").map(String::from)).unwrap_or_default();
    gui::run(view);
}
