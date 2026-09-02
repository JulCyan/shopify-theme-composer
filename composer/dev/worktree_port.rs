use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
use std::path::Path;

use super::theme_toml::sanitize_environment_name;
use super::{DevError, WorktreeState, load_or_create_worktree_state, write_worktree_state};

const AUTO_PORT_WINDOW: u32 = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct WorktreeDevelopmentContext {
    pub(super) identity: String,
    pub(super) development_context: String,
    pub(super) environment: String,
    pub(super) port: u16,
}

trait WorktreePortOperations {
    fn load_or_create_state(&mut self, root: &Path) -> Result<WorktreeState, DevError>;

    fn write_state(&mut self, root: &Path, state: &WorktreeState) -> Result<(), DevError>;

    fn port_available(&mut self, port: u16) -> bool;
}

struct ProductionWorktreePortOperations;

impl WorktreePortOperations for ProductionWorktreePortOperations {
    fn load_or_create_state(&mut self, root: &Path) -> Result<WorktreeState, DevError> {
        load_or_create_worktree_state(root)
    }

    fn write_state(&mut self, root: &Path, state: &WorktreeState) -> Result<(), DevError> {
        write_worktree_state(root, state)
    }

    fn port_available(&mut self, port: u16) -> bool {
        tcp4_port_available(port)
    }
}

pub(super) fn resolve_worktree_context(
    root: &Path,
    store: &str,
    requested_port: i64,
    base_port: u16,
) -> Result<WorktreeDevelopmentContext, DevError> {
    resolve_worktree_context_with_operations(
        root,
        store,
        requested_port,
        i64::from(base_port),
        &mut ProductionWorktreePortOperations,
    )
}

fn resolve_worktree_context_with_operations<O>(
    root: &Path,
    store: &str,
    requested_port: i64,
    base_port: i64,
    operations: &mut O,
) -> Result<WorktreeDevelopmentContext, DevError>
where
    O: WorktreePortOperations,
{
    let mut state = operations.load_or_create_state(root)?;
    let port = if requested_port != 0 {
        let port = u16::try_from(requested_port).map_err(|_| {
            DevError::new(
                "dev-port-invalid",
                format!("--port must be 1-65535, got {requested_port}"),
            )
        })?;
        if port == 0 {
            return Err(DevError::new(
                "dev-port-invalid",
                format!("--port must be 1-65535, got {requested_port}"),
            ));
        }
        if !operations.port_available(port) {
            return Err(DevError::new(
                "dev-worktree-port-unavailable",
                format!("requested worktree dev port {port} is unavailable"),
            ));
        }
        port
    } else {
        select_auto_port(&state, store, base_port, operations)?
    };

    state.set_port(store, port)?;
    operations.write_state(root, &state)?;
    Ok(WorktreeDevelopmentContext {
        identity: state.identity_prefix().to_owned(),
        development_context: state.development_context().to_owned(),
        environment: sanitize_environment_name(&format!(
            "dev-{store}-wt-{}",
            state.environment_prefix()
        )),
        port,
    })
}

fn select_auto_port<O>(
    state: &WorktreeState,
    store: &str,
    base_port: i64,
    operations: &mut O,
) -> Result<u16, DevError>
where
    O: WorktreePortOperations,
{
    let base = u32::try_from(base_port)
        .ok()
        .filter(|port| (1..=65_535).contains(port))
        .ok_or_else(|| {
            DevError::new(
                "dev-worktree-port-window-invalid",
                format!("invalid worktree dev port base {base_port}"),
            )
        })?;
    let window = AUTO_PORT_WINDOW.min(65_535 - base + 1);
    if window == 0 {
        return Err(DevError::new(
            "dev-worktree-port-window-invalid",
            format!("invalid worktree dev port window at base {base}"),
        ));
    }
    let end_exclusive = base + window;
    let cached = state.ports().get(store).copied().map(u32::from);
    let start = cached
        .filter(|port| (base..end_exclusive).contains(port))
        .unwrap_or_else(|| {
            let prefix = u32::from_str_radix(&state.id()[..8], 16)
                .expect("validated worktree identity has eight hexadecimal prefix bytes");
            base + (prefix % window)
        });

    for offset in 0..window {
        let candidate = base + ((start - base + offset) % window);
        let candidate =
            u16::try_from(candidate).expect("validated worktree window stays within u16");
        if operations.port_available(candidate) {
            return Ok(candidate);
        }
    }
    Err(DevError::new(
        "dev-worktree-port-exhausted",
        format!(
            "no available worktree dev port in range {}-{}",
            base,
            end_exclusive - 1
        ),
    ))
}

fn tcp4_port_available(port: u16) -> bool {
    TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, port)).is_ok()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::net::{Ipv4Addr, SocketAddrV4, TcpListener};
    use std::path::Path;

    use crate::dev::{DevError, WorktreeState, parse_worktree_state};

    use super::*;

    #[derive(Clone, Debug, Eq, PartialEq)]
    enum Event {
        Load,
        Write(BTreeMap<String, u16>),
        Probe(u16),
    }

    struct RecordingOperations {
        state: WorktreeState,
        created: bool,
        available: Vec<u16>,
        events: Vec<Event>,
    }

    impl RecordingOperations {
        fn new(state: WorktreeState, created: bool, available: impl Into<Vec<u16>>) -> Self {
            Self {
                state,
                created,
                available: available.into(),
                events: Vec::new(),
            }
        }
    }

    impl WorktreePortOperations for RecordingOperations {
        fn load_or_create_state(&mut self, _root: &Path) -> Result<WorktreeState, DevError> {
            self.events.push(Event::Load);
            if self.created {
                self.events.push(Event::Write(self.state.ports().clone()));
            }
            Ok(self.state.clone())
        }

        fn write_state(&mut self, _root: &Path, state: &WorktreeState) -> Result<(), DevError> {
            self.state = state.clone();
            self.events.push(Event::Write(state.ports().clone()));
            Ok(())
        }

        fn port_available(&mut self, port: u16) -> bool {
            self.events.push(Event::Probe(port));
            self.available.contains(&port)
        }
    }

    fn state(id: &str, cached: Option<u16>) -> WorktreeState {
        let ports = cached
            .map(|port| format!(r#","ports":{{"alpha-store":{port}}}"#))
            .unwrap_or_default();
        parse_worktree_state(
            format!(
                r#"{{"version":2,"id":"{id}","development_context":"Development ({}-alpha-host)"{ports}}}"#,
                &id[..6]
            )
            .as_bytes(),
        )
        .expect("valid synthetic state")
    }

    fn ports(entries: &[(&str, u16)]) -> BTreeMap<String, u16> {
        entries
            .iter()
            .map(|(store, port)| ((*store).to_owned(), *port))
            .collect()
    }

    #[test]
    fn new_state_write_precedes_auto_probes_and_second_write() {
        let mut operations = RecordingOperations::new(
            state("00000002000000000000000000000000", None),
            true,
            vec![9_299],
        );

        let resolved = resolve_worktree_context_with_operations(
            Path::new("/synthetic/project"),
            "alpha-store",
            0,
            9_296,
            &mut operations,
        )
        .expect("resolve auto worktree context");

        assert_eq!(resolved.port, 9_299);
        assert_eq!(resolved.identity, "0000000200000000");
        assert_eq!(resolved.environment, "dev-alpha-store-wt-000000020000");
        assert_eq!(
            resolved.development_context,
            "Development (000000-alpha-host)"
        );
        assert_eq!(
            operations.events,
            [
                Event::Load,
                Event::Write(BTreeMap::new()),
                Event::Probe(9_298),
                Event::Probe(9_299),
                Event::Write(ports(&[("alpha-store", 9_299)])),
            ]
        );
    }

    #[test]
    fn existing_cached_port_starts_circular_probe_and_writes_once() {
        let mut operations = RecordingOperations::new(
            state("00000000000000000000000000000000", Some(9_551)),
            false,
            vec![9_296],
        );

        let resolved = resolve_worktree_context_with_operations(
            Path::new("/synthetic/project"),
            "alpha-store",
            0,
            9_296,
            &mut operations,
        )
        .expect("wrap cached port");

        assert_eq!(resolved.port, 9_296);
        assert_eq!(
            operations.events,
            [
                Event::Load,
                Event::Probe(9_551),
                Event::Probe(9_296),
                Event::Write(ports(&[("alpha-store", 9_296)])),
            ]
        );
    }

    #[test]
    fn selected_store_probe_and_update_preserve_other_store_ports() {
        let initial = parse_worktree_state(
            br#"{"version":2,"id":"0123456789abcdef0123456789abcdef","development_context":"Development (012345-alpha-host)","ports":{"alpha-store":9298,"beta-store":9400}}"#,
        )
        .expect("parse multi-store port state");
        let mut operations = RecordingOperations::new(initial, false, vec![9_298]);

        let resolved = resolve_worktree_context_with_operations(
            Path::new("/synthetic/project"),
            "alpha-store",
            0,
            9_296,
            &mut operations,
        )
        .expect("reuse selected-store cache");

        assert_eq!(resolved.port, 9_298);
        assert_eq!(
            operations.events,
            [
                Event::Load,
                Event::Probe(9_298),
                Event::Write(ports(&[("alpha-store", 9_298), ("beta-store", 9_400)])),
            ]
        );
        assert_eq!(operations.state.ports().get("beta-store"), Some(&9_400));
    }

    #[test]
    fn out_of_window_cache_uses_first_eight_hex_modulo_and_high_window_is_bounded() {
        let cases = [
            (
                "00000105000000000000000000000000",
                Some(9_299),
                9_300,
                9_305,
            ),
            (
                "ffffffff000000000000000000000000",
                Some(9_296),
                65_535,
                65_535,
            ),
        ];
        for (id, cached, base, expected) in cases {
            let mut operations = RecordingOperations::new(state(id, cached), false, vec![expected]);

            let resolved = resolve_worktree_context_with_operations(
                Path::new("/synthetic/project"),
                "alpha-store",
                0,
                base,
                &mut operations,
            )
            .expect("resolve bounded start");

            assert_eq!(resolved.port, expected);
            assert_eq!(operations.events[1], Event::Probe(expected));
        }
    }

    #[test]
    fn explicit_range_and_availability_are_checked_only_after_state_load() {
        for (requested, available, expected_category, expected_events) in [
            (
                49_321,
                vec![49_321],
                None,
                vec![Event::Load, Event::Probe(49_321)],
            ),
            (
                49_321,
                Vec::new(),
                Some("dev-worktree-port-unavailable"),
                vec![Event::Load, Event::Probe(49_321)],
            ),
            (-1, Vec::new(), Some("dev-port-invalid"), vec![Event::Load]),
            (
                65_536,
                Vec::new(),
                Some("dev-port-invalid"),
                vec![Event::Load],
            ),
        ] {
            let mut operations = RecordingOperations::new(
                state("0123456789abcdef0123456789abcdef", None),
                false,
                available,
            );
            let result = resolve_worktree_context_with_operations(
                Path::new("/synthetic/project"),
                "alpha-store",
                requested,
                9_296,
                &mut operations,
            );

            match expected_category {
                None => assert_eq!(result.expect("explicit port").port, requested as u16),
                Some(category) => {
                    assert_eq!(result.expect_err("explicit failure").category(), category)
                }
            }
            assert_eq!(
                &operations.events[..expected_events.len()],
                expected_events.as_slice()
            );
            if expected_category.is_some() {
                assert_eq!(operations.state.ports(), &BTreeMap::new());
                assert_eq!(operations.events.len(), expected_events.len());
            } else {
                assert_eq!(
                    operations.events.last(),
                    Some(&Event::Write(ports(&[("alpha-store", 49_321)])))
                );
            }
        }
    }

    #[test]
    fn explicit_port_accepts_both_inclusive_range_endpoints() {
        for requested in [1, 65_535] {
            let mut operations = RecordingOperations::new(
                state("0123456789abcdef0123456789abcdef", None),
                false,
                vec![requested],
            );

            let resolved = resolve_worktree_context_with_operations(
                Path::new("/synthetic/project"),
                "alpha-store",
                i64::from(requested),
                9_296,
                &mut operations,
            )
            .expect("inclusive explicit endpoint");

            assert_eq!(resolved.port, requested);
            assert_eq!(
                operations.events,
                [
                    Event::Load,
                    Event::Probe(requested),
                    Event::Write(ports(&[("alpha-store", requested)])),
                ]
            );
        }
    }

    #[test]
    fn new_state_is_retained_when_explicit_range_or_availability_fails() {
        for (requested, expected_category, expected_tail) in [
            (-1, "dev-port-invalid", Vec::new()),
            (
                49_321,
                "dev-worktree-port-unavailable",
                vec![Event::Probe(49_321)],
            ),
        ] {
            let initial = state("0123456789abcdef0123456789abcdef", None);
            let mut operations = RecordingOperations::new(initial.clone(), true, Vec::new());

            let error = resolve_worktree_context_with_operations(
                Path::new("/synthetic/project"),
                "alpha-store",
                requested,
                9_296,
                &mut operations,
            )
            .expect_err("explicit failure must retain initial state");

            assert_eq!(error.category(), expected_category);
            let mut expected = vec![Event::Load, Event::Write(BTreeMap::new())];
            expected.extend(expected_tail);
            assert_eq!(operations.events, expected);
            assert_eq!(operations.state, initial);
        }
    }

    #[test]
    fn exhausted_window_retains_created_state_without_update_or_delete() {
        let initial = state("00000000000000000000000000000000", None);
        let mut operations = RecordingOperations::new(initial.clone(), true, Vec::new());

        let error = resolve_worktree_context_with_operations(
            Path::new("/synthetic/project"),
            "alpha-store",
            0,
            9_296,
            &mut operations,
        )
        .expect_err("window must exhaust");

        assert_eq!(error.category(), "dev-worktree-port-exhausted");
        assert_eq!(operations.state, initial);
        assert_eq!(operations.events[0], Event::Load);
        assert_eq!(operations.events[1], Event::Write(BTreeMap::new()));
        assert_eq!(operations.events.len(), 258);
        assert_eq!(operations.events[2], Event::Probe(9_296));
        assert_eq!(operations.events[257], Event::Probe(9_551));
    }

    #[test]
    fn invalid_auto_base_still_loads_and_retains_state_before_failure() {
        for base in [0, 65_536] {
            let initial = state("00000000000000000000000000000000", None);
            let mut operations = RecordingOperations::new(initial.clone(), true, Vec::new());

            let error = resolve_worktree_context_with_operations(
                Path::new("/synthetic/project"),
                "alpha-store",
                0,
                base,
                &mut operations,
            )
            .expect_err("invalid base must fail");

            assert_eq!(error.category(), "dev-worktree-port-window-invalid");
            assert_eq!(
                operations.events,
                [Event::Load, Event::Write(BTreeMap::new())]
            );
            assert_eq!(operations.state, initial);
        }
    }

    #[test]
    fn production_tcp4_probe_observes_dynamic_occupied_and_released_port() {
        let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0))
            .expect("bind dynamic TCP4 fixture");
        let port = listener.local_addr().expect("dynamic address").port();

        assert!(!tcp4_port_available(port));
        drop(listener);
        assert!(tcp4_port_available(port));
    }
}
