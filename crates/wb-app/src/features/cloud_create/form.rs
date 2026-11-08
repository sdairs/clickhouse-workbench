//! What the wizard edits: [`CreateForm`], one value per flag, and the steps it is split into.
//! [`super::args::create_args`] turns it into the argv; nothing here runs anything.

use rune::TextEdit;

use super::regions::Provider;

/// The wizard's steps, in order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    #[default]
    Basics,
    Size,
    Idle,
    Network,
    Options,
    Review,
}

impl Step {
    pub const ALL: [Step; 6] = [
        Step::Basics,
        Step::Size,
        Step::Idle,
        Step::Network,
        Step::Options,
        Step::Review,
    ];

    /// `cloud_create/step/<key>`.
    pub fn key(self) -> &'static str {
        match self {
            Step::Basics => "basics",
            Step::Size => "size",
            Step::Idle => "idle",
            Step::Network => "network",
            Step::Options => "options",
            Step::Review => "review",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Step::Basics => "Basics",
            Step::Size => "Size",
            Step::Idle => "Idle",
            Step::Network => "Network",
            Step::Options => "Options",
            Step::Review => "Review",
        }
    }

    pub fn index(self) -> usize {
        Step::ALL.iter().position(|s| *s == self).unwrap_or(0)
    }

    pub fn next(self) -> Step {
        Step::ALL.get(self.index() + 1).copied().unwrap_or(self)
    }

    pub fn prev(self) -> Step {
        self.index()
            .checked_sub(1)
            .and_then(|i| Step::ALL.get(i).copied())
            .unwrap_or(self)
    }
}

/// `--autoscaling-mode`: vertical (the default, flag omitted) or horizontal.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Vertical,
    Horizontal,
}

/// Who may connect: only the listed addresses, or anyone (`0.0.0.0/0`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access {
    #[default]
    Only,
    Anywhere,
}

/// `--release-channel` (production services only); `None` omits it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Channel {
    Slow,
    Default,
    Fast,
}

impl Channel {
    pub const ALL: [Channel; 3] = [Channel::Slow, Channel::Default, Channel::Fast];

    pub fn as_str(self) -> &'static str {
        match self {
            Channel::Slow => "slow",
            Channel::Default => "default",
            Channel::Fast => "fast",
        }
    }
}

/// One `--ip-allow CIDR[=DESCRIPTION]` row.
#[derive(Clone, Debug, Default)]
pub struct IpRow {
    pub cidr: TextEdit,
    pub description: TextEdit,
}

impl IpRow {
    pub fn new(cidr: &str, description: &str) -> Self {
        Self {
            cidr: TextEdit::new(cidr),
            description: TextEdit::new(description),
        }
    }

    /// Both fields blank: the row is ignored.
    pub fn is_blank(&self) -> bool {
        self.cidr.text.trim().is_empty() && self.description.text.trim().is_empty()
    }
}

/// One `--tag KEY[=VALUE]` row.
#[derive(Clone, Debug, Default)]
pub struct TagRow {
    pub key: TextEdit,
    pub value: TextEdit,
}

impl TagRow {
    pub fn new(key: &str, value: &str) -> Self {
        Self {
            key: TextEdit::new(key),
            value: TextEdit::new(value),
        }
    }

    pub fn is_blank(&self) -> bool {
        self.key.text.trim().is_empty() && self.value.text.trim().is_empty()
    }
}

/// Every value the wizard sets. Blank text fields leave their flag out (the server default).
#[derive(Clone, Debug)]
pub struct CreateForm {
    pub name: TextEdit,
    /// The organization id (`--org-id`).
    pub org: Option<String>,
    pub provider: Provider,
    pub region: String,
    pub mode: Mode,
    /// Vertical: `--num-replicas`.
    pub replicas: TextEdit,
    /// Vertical: `--min-replica-memory-gb` / `--max-replica-memory-gb`.
    pub min_mem: TextEdit,
    pub max_mem: TextEdit,
    /// Horizontal: `--min-replicas` / `--max-replicas`, and one memory for both memory flags.
    pub min_replicas: TextEdit,
    pub max_replicas: TextEdit,
    pub h_mem: TextEdit,
    /// `--profile`, from `cloud service profile list`.
    pub profile: Option<String>,
    /// On by default (flag omitted); off is `--idle-scaling false`.
    pub idle_scaling: bool,
    pub idle_timeout: TextEdit,
    pub access: Access,
    pub ip_rows: Vec<IpRow>,
    /// "I understand this service will accept connections from any IP".
    pub anywhere_ack: bool,
    pub channel: Option<Channel>,
    pub tags: Vec<TagRow>,
    /// `--enable-endpoint mysql`.
    pub mysql: bool,
}

impl Default for CreateForm {
    fn default() -> Self {
        Self {
            name: TextEdit::new(""),
            org: None,
            provider: Provider::Aws,
            region: Provider::Aws.default_region().to_owned(),
            mode: Mode::Vertical,
            replicas: TextEdit::new(""),
            min_mem: TextEdit::new(""),
            max_mem: TextEdit::new(""),
            min_replicas: TextEdit::new(""),
            max_replicas: TextEdit::new(""),
            h_mem: TextEdit::new(""),
            profile: None,
            idle_scaling: true,
            idle_timeout: TextEdit::new(""),
            access: Access::Only,
            ip_rows: vec![IpRow::default()],
            anywhere_ack: false,
            channel: None,
            tags: Vec::new(),
            mysql: false,
        }
    }
}

impl CreateForm {
    /// A form for `org` with everything else at its default.
    pub fn for_org(org: Option<String>) -> Self {
        Self {
            org,
            ..Self::default()
        }
    }

    /// Switches provider, moving the region to the new provider's default unless it is one of
    /// the new provider's regions already.
    pub fn set_provider(&mut self, p: Provider) {
        if self.provider == p {
            return;
        }
        self.provider = p;
        if !p.regions().contains(&self.region.as_str()) {
            self.region = p.default_region().to_owned();
        }
        self.profile = None;
    }

    /// The trimmed name.
    pub fn name(&self) -> &str {
        self.name.text.trim()
    }
}

/// Steps past Network wait for the "Anywhere" acknowledgement (FU-18 4, as FU-08 16 does for
/// Postgres): Next on Network and the Options/Review tabs stay disabled until it is ticked.
pub fn ack_blocks(w: &super::Wizard, to: Step) -> bool {
    to > Step::Network && w.form.access == Access::Anywhere && !w.form.anywhere_ack
}

/// Next's tooltip while the acknowledgement is missing.
pub const TICK_FIRST: &str = "Tick the acknowledgement first";
