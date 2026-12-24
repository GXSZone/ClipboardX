//! Headless one-shot CLI flows (`--check-update-once`, `--sync-webdav-once`) that run without
//! initializing GPUI or touching the resident desktop shell.

use std::io::Write;
use std::process::ExitCode;

use cbx_config::{AppPaths, ConfigStore};
use cbx_domain::UpdateClient;
use cbx_updater::GitHubUpdateClient;

use crate::platform_bundle::global_platform_bundle;

/// Checks the configured update channel once, persisting or clearing the pending update marker
/// while failing closed on uninitialized data directories or unreadable configuration.
pub fn run_check_update_once() -> ExitCode {
    let Ok(paths) = AppPaths::resolve_default() else {
        return ExitCode::FAILURE;
    };
    let caps = global_platform_bundle().capabilities();
    let cfg =
        match ConfigStore::new(paths.config_path).load_existing_readonly_for_os(caps.os_kind()) {
            Ok(Some(cfg)) => cfg,
            // Uninitialized data directory or unreadable/corrupt config MUST fail closed without
            // writing default files or initiating outbound GitHub network requests.
            Ok(None) => return ExitCode::SUCCESS,
            Err(_) => return ExitCode::FAILURE,
        };
    if !cfg.local.background_auto_update {
        crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
        return ExitCode::SUCCESS;
    }
    let client = GitHubUpdateClient::new(env!("CARGO_PKG_VERSION"));
    match client.check_latest(cfg.local.update_channel) {
        Ok(Some(info)) => {
            let clean_found = info.version.trim().trim_start_matches(['v', 'V']);
            let is_ignored = cfg
                .local
                .ignored_update_version
                .as_deref()
                .is_some_and(|ign| {
                    ign.trim()
                        .trim_start_matches(['v', 'V'])
                        .eq_ignore_ascii_case(clean_found)
                });
            if is_ignored {
                crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
            } else {
                crate::runtime::save_or_clear_pending_update(&paths.data_dir, Some(&info));
            }
            ExitCode::SUCCESS
        }
        Ok(None) => {
            crate::runtime::save_or_clear_pending_update(&paths.data_dir, None);
            ExitCode::SUCCESS
        }
        Err(_) => ExitCode::FAILURE,
    }
}

/// Runs a single headless E2EE WebDAV synchronization cycle and prints a concise status summary.
pub fn run_sync_webdav_once(cli_args: &[String]) -> ExitCode {
    let Ok(paths) = AppPaths::resolve_default() else {
        return ExitCode::FAILURE;
    };
    let platform = global_platform_bundle();
    let caps = platform.capabilities();
    let Ok(mut cfg) =
        ConfigStore::new(paths.config_path.clone()).load_or_default_for_os(caps.os_kind())
    else {
        return ExitCode::FAILURE;
    };
    cfg.normalize_legacy_fields();
    let trigger = parse_sync_trigger(cli_args);
    let direction = parse_sync_direction(cli_args);
    match crate::host::storage_worker::run_webdav_sync_once_headless(
        &paths, &cfg, &caps, trigger, direction,
    ) {
        Ok(Some(report)) => {
            let _ = writeln!(std::io::stdout(), "pulled={}", report.pulled_events);
            ExitCode::SUCCESS
        }
        Ok(None) => {
            let _ = writeln!(std::io::stdout(), "pulled=0");
            ExitCode::SUCCESS
        }
        Err(cbx_sync::SyncError::RateLimited {
            retry_after_secs, ..
        }) => {
            let _ = writeln!(std::io::stdout(), "retry_after={retry_after_secs}");
            ExitCode::FAILURE
        }
        Err(_) => ExitCode::FAILURE,
    }
}

fn parse_sync_trigger(cli_args: &[String]) -> cbx_domain::WebDavSyncTrigger {
    cli_args
        .iter()
        .find_map(|arg| arg.strip_prefix("--sync-trigger="))
        .map(|raw| match raw.trim() {
            "mutation" => cbx_domain::WebDavSyncTrigger::AutoMutation,
            "summon" => cbx_domain::WebDavSyncTrigger::PanelSummon,
            _ => cbx_domain::WebDavSyncTrigger::AutoPeriodic,
        })
        .unwrap_or(cbx_domain::WebDavSyncTrigger::AutoPeriodic)
}

fn parse_sync_direction(cli_args: &[String]) -> cbx_domain::SyncDirection {
    cli_args
        .iter()
        .find_map(|arg| arg.strip_prefix("--sync-direction="))
        .map(|raw| match raw.trim() {
            "push" => cbx_domain::SyncDirection::PushOnly,
            "pull" => cbx_domain::SyncDirection::PullOnly,
            _ => cbx_domain::SyncDirection::Bidirectional,
        })
        .unwrap_or(cbx_domain::SyncDirection::Bidirectional)
}

#[cfg(test)]
mod tests {
    use super::{parse_sync_direction, parse_sync_trigger};
    use cbx_domain::{SyncDirection, WebDavSyncTrigger};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn sync_cli_overrides_map_to_triggers_and_directions_with_auto_defaults() {
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx"])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger=mutation"])),
            WebDavSyncTrigger::AutoMutation
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger=summon"])),
            WebDavSyncTrigger::PanelSummon
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger= periodic "])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger=unknown"])),
            WebDavSyncTrigger::AutoPeriodic
        );

        assert_eq!(
            parse_sync_direction(&args(&["clipboardx"])),
            SyncDirection::Bidirectional
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "--sync-direction=push"])),
            SyncDirection::PushOnly
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "--sync-direction=pull"])),
            SyncDirection::PullOnly
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "--sync-direction= both "])),
            SyncDirection::Bidirectional
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "--sync-direction=sideways"])),
            SyncDirection::Bidirectional
        );
    }

    #[test]
    fn counterexample_sync_cli_overrides_ignore_lookalikes_and_keep_first_match() {
        // Flags without the `=` value form or with a prefix/suffix are ignored.
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger", "mutation"])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "prefix--sync-trigger=summon"])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger=mutation=extra"])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "prefix--sync-direction=push"])),
            SyncDirection::Bidirectional
        );

        // Duplicate overrides keep the first occurrence, matching the original `find_map` order.
        assert_eq!(
            parse_sync_trigger(&args(&[
                "clipboardx",
                "--sync-trigger=summon",
                "--sync-trigger=mutation",
            ])),
            WebDavSyncTrigger::PanelSummon
        );
        assert_eq!(
            parse_sync_direction(&args(&[
                "clipboardx",
                "--sync-direction=pull",
                "--sync-direction=push",
            ])),
            SyncDirection::PullOnly
        );

        // Empty value falls back to the automatic default instead of a manual trigger.
        assert_eq!(
            parse_sync_trigger(&args(&["clipboardx", "--sync-trigger="])),
            WebDavSyncTrigger::AutoPeriodic
        );
        assert_eq!(
            parse_sync_direction(&args(&["clipboardx", "--sync-direction="])),
            SyncDirection::Bidirectional
        );
    }
}
