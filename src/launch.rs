//! Only a manual relaunch or an explicit request should bring Settings forward.

pub const SIGN_IN: &str = "--startup";

pub fn opens_settings(args: &[String], already_running: bool) -> bool {
    args.iter().any(|a| a == "--settings") || (already_running && !args.iter().any(|a| a == SIGN_IN))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shows(args: &[&str], running: bool) -> bool {
        opens_settings(&args.iter().map(|s| s.to_string()).collect::<Vec<_>>(), running)
    }

    #[test]
    fn sign_in_is_quiet_for_both_first_and_second_instance() {
        assert!(!shows(&[SIGN_IN], false));
        assert!(!shows(&[SIGN_IN], true));
    }

    #[test]
    fn a_manual_relaunch_opens_settings_but_a_plain_first_launch_does_not() {
        assert!(!shows(&[], false));
        assert!(shows(&[], true));
        assert!(shows(&["--startup-notes"], true));
    }

    #[test]
    fn an_explicit_settings_request_always_wins() {
        for running in [false, true] {
            assert!(shows(&["--settings"], running));
            assert!(shows(&[SIGN_IN, "--settings"], running));
        }
    }

    #[test]
    fn the_store_startup_task_supplies_the_same_flag_as_the_run_entry() {
        let manifest = include_str!("../package/store/AppxManifest.xml");
        let marker = format!("uap10:Parameters=\"{SIGN_IN}\"");
        let startup = manifest.split_once("Category=\"windows.startupTask\"").unwrap().1;
        assert!(startup.split_once('>').unwrap().0.contains(&marker));
        assert_eq!(manifest.matches(&marker).count(), 1);
    }
}
