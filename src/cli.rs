use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

use crate::util::DEFAULT_IMAGE;

/// Static, topic-grouped `--help` text. clap renders subcommands under a
/// single "Commands:" heading with no per-group support, so the top-level
/// help is hand-maintained here; `grouped_help_covers_every_subcommand`
/// guards against drift when a command is added or renamed.
const GROUPED_HELP: &str = "a lil exe.dev you run yourself - microVMs on your tailnet

Usage: lilbox <COMMAND>

Boxes:
  new          Create a new persistent microVM
  run          Boot an ephemeral box, run a command, and discard it
  fork         Snapshot a box and boot a clone
  rebuild      Recreate a box on an image while preserving its home volume

Using a box:
  attach       Open a shell (or run a command) in a box
  exec         Run a command in a box
  cp           Copy a file to or from a box (box side is NAME:/path)
  logs         Show a box's captured output
  provision    Re-run a box template's setup script

Inspecting:
  ls           List boxes
  stat         Show detailed box information
  url          Print a box's published URL
  volumes      List persistent home volumes

Lifecycle:
  stop         Stop a running box
  start        Start a stopped box
  restart      Restart a box
  rm           Remove a box
  gc           Reap boxes whose TTL has elapsed

Tailnet:
  expose       Publish a box over Tailscale HTTPS
  unexpose     Stop publishing a box
  join         Join a box to the tailnet as its own node
  leave        Log a box out of the tailnet

Templates & images:
  templates    List available templates
  template     Manage user-installed templates
  image        Manage the embedded microsandbox image cache

Agents:
  agent        Run a coding agent in a microVM against a mounted workspace
  hc           Install the herdr-core agent template (`lilbox hc --help`)

Admin:
  auth         Manage the stored tailnet OAuth credential
  gateway      SSH server / forced-command entry point (`lilbox gateway --help`)
  doctor       Check the local runtime and Tailscale installation
  completions  Generate a shell completion script
  help         Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
";

#[derive(Parser)]
#[command(
    name = "lilbox",
    about = "a lil exe.dev you run yourself - microVMs on your tailnet",
    override_help = GROUPED_HELP
)]
pub(crate) struct Cli {
    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Subcommand)]
pub(crate) enum Command {
    // Boxes
    /// Create a new persistent microVM.
    New(NewArgs),
    /// Boot an ephemeral box, run a command, and discard it.
    Run(RunArgs),
    /// Snapshot a box and boot a clone.
    Fork {
        name: String,
        newname: Option<String>,
        /// Leave the tailnet first when the box is joined, instead of refusing.
        #[arg(long)]
        force: bool,
    },
    /// Recreate a box on an image while preserving its home volume.
    Rebuild {
        name: String,
        #[arg(long)]
        image: Option<String>,
    },

    // Using a box
    /// Open a shell (or run a command) in a box via the local runtime.
    #[command(visible_alias = "ssh")]
    Attach(ExecArgs),
    /// Run a command in a box.
    Exec(ExecArgs),
    /// Copy a file to or from a box (box side is NAME:/path).
    Cp { src: String, dst: String },
    /// Show a box's captured output.
    Logs(LogsArgs),
    /// Re-run a box template's setup script.
    Provision { name: String },
    /// Run a coding agent in a microVM against a mounted workspace.
    Agent(AgentArgs),
    /// herdr-core (hc) integration.
    Hc(HcArgs),

    // Inspecting
    /// List boxes.
    Ls {
        /// Emit machine-readable JSON.
        #[arg(long)]
        json: bool,
    },
    /// Show detailed box information.
    Stat { name: String },
    /// Print a box's published URL.
    Url {
        name: String,
        /// Open the URL in the browser, too (no-op with a warning on hosts
        /// without a browser opener, e.g. headless servers).
        #[arg(long)]
        open: bool,
    },
    /// List persistent home volumes.
    Volumes,

    // Lifecycle
    /// Stop a running box.
    Stop { name: String },
    /// Start a stopped box.
    Start { name: String },
    /// Restart a box.
    Restart { name: String },
    /// Remove a box.
    Rm {
        name: String,
        #[arg(long)]
        keep_data: bool,
    },
    /// Reap boxes whose TTL has elapsed.
    Gc,

    // Tailnet
    /// Publish a box over Tailscale HTTPS.
    Expose {
        name: String,
        #[arg(long)]
        public: bool,
    },
    /// Stop publishing a box.
    Unexpose { name: String },
    /// Join a box to the tailnet as its own node.
    Join {
        name: String,
        /// ACL tag to advertise (defaults to the [tailscale] tag).
        #[arg(long)]
        tailnet_tag: Option<String>,
    },
    /// Log a box out of the tailnet.
    Leave { name: String },

    // Templates & images
    /// List available templates.
    Templates,
    /// Manage user-installed templates.
    Template(TemplateArgs),
    /// Manage the embedded microsandbox image cache.
    Image(ImageArgs),

    // Admin
    /// Manage the stored tailnet OAuth credential.
    Auth(AuthArgs),
    /// SSH gateway: with `--listen` (or `[gateway] listen` in config), act as
    /// a standalone SSH server — the exe.dev-style UX: `ssh <box>@host`
    /// attaches, `ssh new@host` creates, `ssh host ls` runs allowlisted
    /// commands. Without it, act as an SSH forced command dispatching
    /// $SSH_ORIGINAL_COMMAND through a strict allowlist (wired as
    /// `command="lilbox gateway"` in authorized_keys).
    Gateway(GatewayArgs),
    /// Check the local runtime and Tailscale installation.
    Doctor,
    /// Generate a shell completion script.
    Completions {
        /// Shell to generate completions for.
        shell: clap_complete::Shell,
    },
}

#[derive(Args)]
pub(crate) struct ImageArgs {
    #[command(subcommand)]
    pub(crate) command: ImageCommand,
}

#[derive(Subcommand)]
pub(crate) enum ImageCommand {
    /// Import an OCI or Docker archive into the image cache.
    Load {
        archive: PathBuf,
        #[arg(short, long)]
        tag: String,
    },
    /// List cached images.
    Ls,
    /// Pull a base image, append a marker layer, and load it under a new tag.
    Overlay {
        base: String,
        #[arg(long)]
        tag: String,
    },
    /// Pull a base image, append a Tailscale layer, and load it under a new tag.
    Tailscalify {
        base: String,
        #[arg(long)]
        tag: String,
    },
}

#[derive(Args)]
pub(crate) struct AuthArgs {
    #[command(subcommand)]
    pub(crate) command: AuthCommand,
}

#[derive(Subcommand)]
pub(crate) enum AuthCommand {
    /// Store a tailscale OAuth client credential (prompts when flags are absent).
    Login {
        /// OAuth client ID (prompted for when omitted).
        #[arg(long)]
        client_id: Option<String>,
        /// Read the OAuth client secret from stdin instead of prompting.
        #[arg(long)]
        client_secret_stdin: bool,
        /// Store without verifying the credential against the Tailscale API.
        #[arg(long)]
        no_verify: bool,
    },
    /// Remove the stored credential.
    Logout,
    /// Show which tailscale credential source is in effect (never prints secrets).
    Status,
}

#[derive(Args)]
pub(crate) struct TemplateArgs {
    #[command(subcommand)]
    pub(crate) command: TemplateCommand,
}

#[derive(Subcommand)]
pub(crate) enum TemplateCommand {
    /// Install a template from a git URL or a local directory.
    Add {
        source: String,
        /// Name to install the template under (default: derived from source).
        #[arg(long)]
        name: Option<String>,
        /// Overwrite an existing template with the same name.
        #[arg(long)]
        force: bool,
    },
    /// Remove an installed user template.
    Remove { name: String },
}

#[derive(Args, Default)]
pub(crate) struct NewArgs {
    pub(crate) name: Option<String>,
    /// exe.dev grammar: `new --name=foo` (positional still works; clap
    /// rejects giving both).
    #[arg(long = "name", conflicts_with = "name")]
    pub(crate) name_flag: Option<String>,
    #[arg(long)]
    pub(crate) template: Option<String>,
    #[arg(long)]
    pub(crate) image: Option<String>,
    #[arg(long)]
    pub(crate) port: Option<u16>,
    #[arg(long)]
    pub(crate) cpus: Option<u8>,
    #[arg(long)]
    pub(crate) memory: Option<String>,
    #[arg(long)]
    pub(crate) rebuild: bool,
    #[arg(long)]
    pub(crate) no_persist: bool,
    #[arg(long)]
    pub(crate) volume: Option<String>,
    #[arg(long)]
    pub(crate) ttl: Option<String>,
    #[arg(long)]
    pub(crate) idle_timeout: Option<String>,
    /// Tailnet ACL tag to advertise when joining (default: tag:lilbox-vm).
    /// Implies --tailnet.
    #[arg(long)]
    pub(crate) tailnet_tag: Option<String>,
    /// Join the tailnet (auto-builds a cached tailnet-capable variant of the
    /// image if needed). Implied by --tailnet-tag, or by [tailscale] auto = true.
    #[arg(long, visible_alias = "tailscale")]
    pub(crate) tailnet: bool,
    /// Attach to a guest shell once the box is up. Used by the gateway server
    /// for interactive sessions; local `lilbox attach <box>` is the normal path.
    #[arg(long, hide = true)]
    pub(crate) attach: bool,
}

#[derive(Args)]
pub(crate) struct GatewayArgs {
    /// Listen as a standalone SSH server (e.g. 0.0.0.0:2222) instead of
    /// reading $SSH_ORIGINAL_COMMAND. Defaults to [gateway] listen in config.
    #[arg(long)]
    pub(crate) listen: Option<String>,
}

#[derive(Args)]
pub(crate) struct ExecArgs {
    pub(crate) name: String,
    #[arg(last = true)]
    pub(crate) cmd: Vec<String>,
}

#[derive(Args)]
pub(crate) struct RunArgs {
    #[arg(long, default_value = DEFAULT_IMAGE)]
    pub(crate) image: String,
    #[arg(long)]
    pub(crate) ttl: Option<String>,
    #[arg(last = true)]
    pub(crate) cmd: Vec<String>,
}

#[derive(Args)]
pub(crate) struct LogsArgs {
    pub(crate) name: String,
    /// Keep streaming newly appended output.
    #[arg(short, long)]
    pub(crate) follow: bool,
    /// Show only the last N captured chunks.
    #[arg(long)]
    pub(crate) tail: Option<usize>,
    /// Comma-separated stdout, stderr, output, system, or all.
    #[arg(long)]
    pub(crate) source: Option<String>,
}

#[derive(Args)]
pub(crate) struct AgentArgs {
    /// Guest executable, e.g. claude, codex, pi, or opencode.
    #[arg(default_value = "claude")]
    pub(crate) agent: String,
    #[arg(long)]
    pub(crate) name: Option<String>,
    /// Use an alternate image that already contains the agent.
    #[arg(long)]
    pub(crate) image: Option<String>,
    #[arg(long, conflicts_with = "clone")]
    pub(crate) workspace: Option<PathBuf>,
    #[arg(long)]
    pub(crate) clone: Option<String>,
    #[arg(long)]
    pub(crate) agents_file: Option<PathBuf>,
    /// Boot the workspace VM without starting the agent.
    #[arg(long, conflicts_with_all = ["env", "agent_args"])]
    pub(crate) prepare: bool,
    /// Use a host environment variable as a secret for one exact HTTPS host.
    #[arg(long, value_name = "VAR=HOST")]
    pub(crate) secret_env: Vec<String>,
    /// Extra KEY=VAL environment for the guest agent exec. Transient: passed to
    /// the exec call only, never persisted in the sandbox config.
    #[arg(long = "env", value_name = "KEY=VAL")]
    pub(crate) env: Vec<String>,
    /// Arguments passed directly to the guest agent executable.
    #[arg(last = true)]
    pub(crate) agent_args: Vec<String>,
}

#[derive(Subcommand)]
pub(crate) enum HcCommand {
    /// Install the `lilbox-agent` template for herdr-core (hc): one microVM
    /// per directory, coding agent inside, real OSC 7501 agent state. With
    /// --remote-host, also install `lilbox-remote`, which boots the box on a
    /// lilbox SSH gateway host instead of locally.
    Install {
        /// SSH target of a lilbox gateway host (e.g. lilbox@box-host) for the
        /// remote template flavor.
        #[arg(long, value_name = "USER@HOST")]
        remote_host: Option<String>,
        /// Image for newly created boxes, baked into the templates as
        /// LILBOX_IMAGE (e.g. ghcr.io/boldsoftware/exeuntu, which ships pi,
        /// claude, codex, and opencode preinstalled).
        #[arg(long)]
        image: Option<String>,
        /// Agent command exec'd inside the box, baked into the templates as
        /// LILBOX_AGENT_CMD (default claude).
        #[arg(long)]
        agent: Option<String>,
        /// Create remote boxes as tailnet nodes (`new --tailnet`), baked into
        /// the remote template as LILBOX_TAILNET=1 — needed to reach
        /// tailnet-only services like a model gateway from inside boxes.
        #[arg(long)]
        tailnet: bool,
    },
}

#[derive(Args)]
pub(crate) struct HcArgs {
    #[command(subcommand)]
    pub(crate) command: HcCommand,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn grouped_help_covers_every_subcommand() {
        // GROUPED_HELP is hand-maintained (clap renders subcommands under a
        // single heading, so topic grouping is static text). Fail loudly when
        // a command is added/renamed without updating it.
        for sub in Cli::command().get_subcommands() {
            let name = sub.get_name();
            assert!(
                GROUPED_HELP.contains(&format!("\n  {name} ")),
                "GROUPED_HELP is missing '{name}' — add it under the right topic"
            );
        }
    }
}
