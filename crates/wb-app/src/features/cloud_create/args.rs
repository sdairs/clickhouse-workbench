//! [`create_args`]: the one source of the `cloud service create` argv, for both the Review
//! step's preview and the run. Pure: it validates the form and either returns the argv or every
//! field error, each naming its field (and so its step and element key).

use std::net::IpAddr;

use super::form::{Access, CreateForm, Mode, Step};
use super::regions::{DEFAULT_REGION, Provider};

/// The most memory per replica chctl allows (paid organizations).
pub const MAX_MEMORY_GB: u32 = 356;
/// Above this, unpaid organizations are refused: a hint, not an error.
pub const UNPAID_MEMORY_GB: u32 = 120;
pub const MIN_MEMORY_GB: u32 = 8;
pub const MAX_REPLICAS: u32 = 50;
pub const MIN_IDLE_MINUTES: u32 = 5;
/// What "Anywhere" means: chctl's default when no `--ip-allow` is given.
pub const ANYWHERE: &str = "0.0.0.0/0";

/// A field the wizard can flag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FieldId {
    Name,
    Org,
    Region,
    Replicas,
    MinMem,
    MaxMem,
    MinReplicas,
    MaxReplicas,
    /// Horizontal mode's one memory field.
    HMem,
    IdleTimeout,
    /// The CIDR of `ip_rows[i]`.
    Ip(usize),
    /// "Only these addresses" with no address.
    IpList,
    AnywhereAck,
    Tag(usize),
}

impl FieldId {
    /// The field's element key after `cloud_create/`.
    pub fn key(self) -> String {
        match self {
            FieldId::Name => "name".into(),
            FieldId::Org => "org".into(),
            FieldId::Region => "region".into(),
            FieldId::Replicas => "replicas".into(),
            FieldId::MinMem => "min-mem".into(),
            FieldId::MaxMem => "max-mem".into(),
            FieldId::MinReplicas => "min-replicas".into(),
            FieldId::MaxReplicas => "max-replicas".into(),
            FieldId::HMem => "mem".into(),
            FieldId::IdleTimeout => "idle-timeout".into(),
            FieldId::Ip(i) => format!("ip/{i}"),
            FieldId::IpList => "ip".into(),
            FieldId::AnywhereAck => "ip-anywhere-ack".into(),
            FieldId::Tag(i) => format!("tag/{i}"),
        }
    }

    pub fn step(self) -> Step {
        match self {
            FieldId::Name | FieldId::Org | FieldId::Region => Step::Basics,
            FieldId::Replicas
            | FieldId::MinMem
            | FieldId::MaxMem
            | FieldId::MinReplicas
            | FieldId::MaxReplicas
            | FieldId::HMem => Step::Size,
            FieldId::IdleTimeout => Step::Idle,
            FieldId::Ip(_) | FieldId::IpList | FieldId::AnywhereAck => Step::Network,
            FieldId::Tag(_) => Step::Options,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldError {
    pub field: FieldId,
    pub message: String,
}

fn err(field: FieldId, message: impl Into<String>) -> FieldError {
    FieldError {
        field,
        message: message.into(),
    }
}

/// A whole number in `lo..=hi`, or `None` for a blank field.
fn number(text: &str, lo: u32, hi: u32, what: &str) -> Result<Option<u32>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    match t.parse::<u32>() {
        Ok(n) if (lo..=hi).contains(&n) => Ok(Some(n)),
        _ if hi == u32::MAX => Err(format!("{what}: a whole number, at least {lo}")),
        _ => Err(format!("{what}: a whole number from {lo} to {hi}")),
    }
}

/// Memory per replica in GB: a multiple of 4, at least 8, at most 356.
fn memory(text: &str) -> Result<Option<u32>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let Ok(n) = t.parse::<u32>() else {
        return Err("A whole number of GiB".into());
    };
    if n < MIN_MEMORY_GB {
        return Err(format!("At least {MIN_MEMORY_GB} GiB"));
    }
    if n % 4 != 0 {
        return Err("A multiple of 4 GiB".into());
    }
    if n > MAX_MEMORY_GB {
        return Err(format!("At most {MAX_MEMORY_GB} GiB"));
    }
    Ok(Some(n))
}

/// An IPv4 or IPv6 address, optionally with a prefix length (`203.0.113.0/24`, `2001:db8::/32`).
pub fn valid_cidr(s: &str) -> bool {
    let (addr, prefix) = match s.split_once('/') {
        Some((a, p)) => (a, Some(p)),
        None => (s, None),
    };
    let Ok(ip) = addr.parse::<IpAddr>() else {
        return false;
    };
    let max = if ip.is_ipv4() { 32 } else { 128 };
    match prefix {
        None => true,
        Some(p) => p.parse::<u8>().is_ok_and(|n| n <= max) && !p.starts_with('+'),
    }
}

/// The warning under a memory field above 120 GiB (FU-18 7): the value is valid, but unpaid
/// organizations refuse it.
pub const UNPAID_WARNING: &str = "May be rejected on unpaid organizations (up to 120 GiB)";

pub fn memory_hint(text: &str) -> Option<&'static str> {
    let n: u32 = text.trim().parse().ok()?;
    (n > UNPAID_MEMORY_GB && n <= MAX_MEMORY_GB).then_some(UNPAID_WARNING)
}

/// Every field error in the form.
pub fn errors(form: &CreateForm) -> Vec<FieldError> {
    create_args(form).err().unwrap_or_default()
}

/// The errors of one step.
pub fn step_errors(form: &CreateForm, step: Step) -> Vec<FieldError> {
    errors(form)
        .into_iter()
        .filter(|e| e.field.step() == step)
        .collect()
}

/// `cloud service create --name N … --org-id O --json`, or every field error. Flags at their
/// chctl default are left out, so the minimal form is `--name N --org-id O --json`.
pub fn create_args(form: &CreateForm) -> Result<Vec<String>, Vec<FieldError>> {
    let mut errs = Vec::new();
    let mut a: Vec<String> = ["cloud", "service", "create"].map(String::from).to_vec();
    let flag = |a: &mut Vec<String>, f: &str, v: String| {
        a.push(f.to_owned());
        a.push(v);
    };

    // Basics.
    let name = form.name();
    if name.is_empty() {
        errs.push(err(FieldId::Name, "Name the service"));
    }
    flag(&mut a, "--name", name.to_owned());
    if form.provider != Provider::Aws {
        flag(&mut a, "--provider", form.provider.as_str().to_owned());
    }
    let region = form.region.trim();
    if region.is_empty() {
        errs.push(err(FieldId::Region, "Choose a region"));
    } else if !(form.provider == Provider::Aws && region == DEFAULT_REGION) {
        flag(&mut a, "--region", region.to_owned());
    }
    let org = form.org.as_deref().filter(|o| !o.is_empty());
    if org.is_none() {
        errs.push(err(FieldId::Org, "Choose an organization"));
    }

    // Size.
    match form.mode {
        Mode::Vertical => {
            match number(&form.replicas.text, 1, MAX_REPLICAS, "Replicas") {
                Ok(Some(n)) => flag(&mut a, "--num-replicas", n.to_string()),
                Ok(None) => {}
                Err(e) => errs.push(err(FieldId::Replicas, e)),
            }
            let min = memory(&form.min_mem.text).map_err(|e| err(FieldId::MinMem, e));
            let max = memory(&form.max_mem.text).map_err(|e| err(FieldId::MaxMem, e));
            if let (Ok(Some(lo)), Ok(Some(hi))) = (&min, &max)
                && lo > hi
            {
                errs.push(err(FieldId::MinMem, "Minimum is above the maximum"));
            }
            match min {
                Ok(Some(n)) => flag(&mut a, "--min-replica-memory-gb", n.to_string()),
                Ok(None) => {}
                Err(e) => errs.push(e),
            }
            match max {
                Ok(Some(n)) => flag(&mut a, "--max-replica-memory-gb", n.to_string()),
                Ok(None) => {}
                Err(e) => errs.push(e),
            }
        }
        Mode::Horizontal => {
            flag(&mut a, "--autoscaling-mode", "horizontal".to_owned());
            let lo = number(&form.min_replicas.text, 1, MAX_REPLICAS, "Minimum replicas")
                .map_err(|e| err(FieldId::MinReplicas, e));
            let hi = number(&form.max_replicas.text, 1, MAX_REPLICAS, "Maximum replicas")
                .map_err(|e| err(FieldId::MaxReplicas, e));
            match (lo, hi) {
                (Ok(Some(lo)), Ok(Some(hi))) if lo > hi => {
                    errs.push(err(FieldId::MinReplicas, "Minimum is above the maximum"));
                }
                (Ok(Some(lo)), Ok(Some(hi))) => {
                    flag(&mut a, "--min-replicas", lo.to_string());
                    flag(&mut a, "--max-replicas", hi.to_string());
                }
                (Ok(None), Ok(None)) => {}
                (Ok(None), Ok(Some(_))) => {
                    errs.push(err(FieldId::MinReplicas, "Set both, or neither"));
                }
                (Ok(Some(_)), Ok(None)) => {
                    errs.push(err(FieldId::MaxReplicas, "Set both, or neither"));
                }
                (lo, hi) => errs.extend(lo.err().into_iter().chain(hi.err())),
            }
            match memory(&form.h_mem.text) {
                Ok(Some(n)) => {
                    flag(&mut a, "--min-replica-memory-gb", n.to_string());
                    flag(&mut a, "--max-replica-memory-gb", n.to_string());
                }
                Ok(None) => {}
                Err(e) => errs.push(err(FieldId::HMem, e)),
            }
        }
    }
    if let Some(p) = form.profile.as_deref().filter(|p| !p.is_empty()) {
        flag(&mut a, "--profile", p.to_owned());
    }

    // Idle.
    if !form.idle_scaling {
        flag(&mut a, "--idle-scaling", "false".to_owned());
    } else {
        match number(
            &form.idle_timeout.text,
            MIN_IDLE_MINUTES,
            u32::MAX,
            "Idle after",
        ) {
            Ok(Some(n)) => flag(&mut a, "--idle-timeout-minutes", n.to_string()),
            Ok(None) => {}
            Err(_) => errs.push(err(
                FieldId::IdleTimeout,
                format!("At least {MIN_IDLE_MINUTES} minutes"),
            )),
        }
    }

    // Network.
    match form.access {
        Access::Only => {
            let mut any = false;
            for (i, r) in form.ip_rows.iter().enumerate() {
                if r.is_blank() {
                    continue;
                }
                let cidr = r.cidr.text.trim();
                if !valid_cidr(cidr) {
                    errs.push(err(
                        FieldId::Ip(i),
                        "An IPv4 or IPv6 address or CIDR (203.0.113.0/24)",
                    ));
                    continue;
                }
                any = true;
                let desc = r.description.text.trim();
                let v = if desc.is_empty() {
                    cidr.to_owned()
                } else {
                    format!("{cidr}={desc}")
                };
                flag(&mut a, "--ip-allow", v);
            }
            let bad_rows = errs.iter().any(|e| matches!(e.field, FieldId::Ip(_)));
            if !any && !bad_rows {
                errs.push(err(
                    FieldId::IpList,
                    "Add at least one address, or choose Anywhere",
                ));
            }
        }
        Access::Anywhere => {
            if !form.anywhere_ack {
                errs.push(err(
                    FieldId::AnywhereAck,
                    "Tick this to open the service to every IP",
                ));
            }
            // chctl opens a service with no `--ip-allow` to 0.0.0.0/0: the flag is left out.
        }
    }

    // Options.
    if let Some(c) = form.channel {
        flag(&mut a, "--release-channel", c.as_str().to_owned());
    }
    for (i, t) in form.tags.iter().enumerate() {
        if t.is_blank() {
            continue;
        }
        let key = t.key.text.trim();
        if key.is_empty() || key.contains('=') {
            errs.push(err(FieldId::Tag(i), "A key, without ="));
            continue;
        }
        let value = t.value.text.trim();
        let v = if value.is_empty() {
            key.to_owned()
        } else {
            format!("{key}={value}")
        };
        flag(&mut a, "--tag", v);
    }
    if form.mysql {
        flag(&mut a, "--enable-endpoint", "mysql".to_owned());
    }

    if let Some(o) = org {
        flag(&mut a, "--org-id", o.to_owned());
    }
    a.push("--json".to_owned());
    if errs.is_empty() { Ok(a) } else { Err(errs) }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use rune::TextEdit;

    use super::super::form::{Channel, IpRow, TagRow};
    use super::*;

    fn minimal() -> CreateForm {
        let mut f = CreateForm::for_org(Some("o".into()));
        f.name = TextEdit::new("  x ");
        f.ip_rows = vec![IpRow::new("203.0.113.7", "")];
        f
    }

    fn fields(f: &CreateForm) -> Vec<FieldId> {
        errors(f).into_iter().map(|e| e.field).collect()
    }

    #[test]
    fn the_minimal_form_leaves_every_default_out() {
        let mut f = minimal();
        f.access = Access::Anywhere;
        f.anywhere_ack = true;
        let a = create_args(&f).expect("valid");
        assert_eq!(
            a,
            [
                "cloud", "service", "create", "--name", "x", "--org-id", "o", "--json"
            ]
        );
        // With one address instead: only that address is sent.
        let a = create_args(&minimal()).expect("valid");
        assert_eq!(
            a.join(" "),
            "cloud service create --name x --ip-allow 203.0.113.7 --org-id o --json"
        );
    }

    #[test]
    fn the_maximal_vertical_form() {
        let mut f = minimal();
        f.name = TextEdit::new("analytics-staging");
        f.set_provider(Provider::Gcp);
        f.region = "europe-west4".into();
        f.replicas = TextEdit::new("2");
        f.min_mem = TextEdit::new("8");
        f.max_mem = TextEdit::new("128");
        f.profile = Some("v1-default".into());
        f.idle_timeout = TextEdit::new("15");
        f.ip_rows = vec![
            IpRow::new("203.0.113.0/24", "office"),
            IpRow::default(),
            IpRow::new("2001:db8::/32", "vpn east"),
        ];
        f.channel = Some(Channel::Fast);
        f.tags = vec![TagRow::new("team", "data"), TagRow::new("ephemeral", "")];
        f.mysql = true;
        let a = create_args(&f).expect("valid");
        assert_eq!(
            a,
            [
                "cloud",
                "service",
                "create",
                "--name",
                "analytics-staging",
                "--provider",
                "gcp",
                "--region",
                "europe-west4",
                "--num-replicas",
                "2",
                "--min-replica-memory-gb",
                "8",
                "--max-replica-memory-gb",
                "128",
                "--profile",
                "v1-default",
                "--idle-timeout-minutes",
                "15",
                "--ip-allow",
                "203.0.113.0/24=office",
                "--ip-allow",
                "2001:db8::/32=vpn east",
                "--release-channel",
                "fast",
                "--tag",
                "team=data",
                "--tag",
                "ephemeral",
                "--enable-endpoint",
                "mysql",
                "--org-id",
                "o",
                "--json"
            ]
        );
        assert_eq!(memory_hint("128"), Some(UNPAID_WARNING));
        assert_eq!(memory_hint("120"), None);
    }

    #[test]
    fn horizontal_and_idle_off() {
        let mut f = minimal();
        f.mode = Mode::Horizontal;
        f.min_replicas = TextEdit::new("2");
        f.max_replicas = TextEdit::new("6");
        f.h_mem = TextEdit::new("16");
        f.replicas = TextEdit::new("not used in horizontal mode");
        f.idle_scaling = false;
        f.idle_timeout = TextEdit::new("3");
        let a = create_args(&f).expect("valid").join(" ");
        assert_eq!(
            a,
            "cloud service create --name x --autoscaling-mode horizontal --min-replicas 2 \
             --max-replicas 6 --min-replica-memory-gb 16 --max-replica-memory-gb 16 \
             --idle-scaling false --ip-allow 203.0.113.7 --org-id o --json"
        );
        f.min_replicas = TextEdit::new("");
        assert_eq!(fields(&f), [FieldId::MinReplicas]);
        f.min_replicas = TextEdit::new("7");
        assert_eq!(fields(&f), [FieldId::MinReplicas]);
        f.min_replicas = TextEdit::new("51");
        assert_eq!(fields(&f), [FieldId::MinReplicas]);
    }

    #[test]
    fn field_errors_for_memory_idle_and_cidr() {
        let with = |min: &str, max: &str| {
            let mut f = minimal();
            f.min_mem = TextEdit::new(min);
            f.max_mem = TextEdit::new(max);
            errors(&f)
        };
        let e = with("6", "");
        assert_eq!(e.len(), 1);
        assert_eq!(e[0].field, FieldId::MinMem);
        assert!(e[0].message.contains("At least 8"), "{e:?}");
        let e = with("10", "");
        assert_eq!(e[0].field, FieldId::MinMem);
        assert!(e[0].message.contains("multiple of 4"), "{e:?}");
        let e = with("", "360");
        assert_eq!(e[0].field, FieldId::MaxMem);
        let e = with("32", "16");
        assert_eq!(e.len(), 1);
        assert!(e[0].message.contains("above the maximum"), "{e:?}");

        let mut f = minimal();
        f.idle_timeout = TextEdit::new("3");
        assert_eq!(fields(&f), [FieldId::IdleTimeout]);
        assert_eq!(FieldId::IdleTimeout.step(), Step::Idle);

        let mut f = minimal();
        f.ip_rows = vec![
            IpRow::new("10.0.0.0/33", "x"),
            IpRow::new("2001:db8::/129", ""),
        ];
        assert_eq!(fields(&f), [FieldId::Ip(0), FieldId::Ip(1)]);
        f.ip_rows = vec![IpRow::new("office", "")];
        assert_eq!(fields(&f), [FieldId::Ip(0)]);
        assert_eq!(FieldId::Ip(0).key(), "ip/0");

        let mut f = minimal();
        f.replicas = TextEdit::new("0");
        f.name = TextEdit::new("   ");
        f.region = String::new();
        f.org = None;
        f.tags = vec![TagRow::new("", "v")];
        assert_eq!(
            fields(&f),
            [
                FieldId::Name,
                FieldId::Region,
                FieldId::Org,
                FieldId::Replicas,
                FieldId::Tag(0)
            ]
        );
    }

    #[test]
    fn network_needs_an_address_or_the_acknowledgement() {
        let mut f = minimal();
        f.ip_rows = vec![IpRow::default()];
        assert_eq!(fields(&f), [FieldId::IpList]);
        f.ip_rows.clear();
        assert_eq!(fields(&f), [FieldId::IpList]);
        f.access = Access::Anywhere;
        assert_eq!(fields(&f), [FieldId::AnywhereAck]);
        assert_eq!(step_errors(&f, Step::Network).len(), 1);
        assert!(step_errors(&f, Step::Basics).is_empty());
        f.anywhere_ack = true;
        assert!(errors(&f).is_empty());
    }

    #[test]
    fn cidrs() {
        for ok in [
            "203.0.113.7",
            "203.0.113.0/24",
            "0.0.0.0/0",
            "2001:db8::/32",
            "::1",
        ] {
            assert!(valid_cidr(ok), "{ok}");
        }
        for bad in [
            "",
            "office",
            "203.0.113.0/",
            "203.0.113.0/33",
            "1.2.3",
            "::/x",
            "1.2.3.4/+8",
        ] {
            assert!(!valid_cidr(bad), "{bad}");
        }
    }
}
