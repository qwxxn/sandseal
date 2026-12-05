use clap::{Parser, Subcommand};
use std::path::PathBuf;

pub const DEFAULT_API_URL: &str = "https://sandseal.io";

pub fn resolve_api_url(flag: Option<&str>) -> &str {
    flag.unwrap_or(DEFAULT_API_URL)
}

#[derive(Parser)]
#[command(name = "sandseal", version, about = "Isolated Docker sandboxes for AI coding agents")]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,

    /// Enable debug mode (bash shell instead of agent CLI)
    #[arg(short, long, global = true)]
    pub debug: bool,
}

#[derive(Subcommand)]
pub enum Command {
    /// Start a sandbox for the given project directory
    Start(StartArgs),
    /// Build (or rebuild) the sandbox image without starting a container
    Build(BuildArgs),
    /// Destroy sandbox(es) for a project
    Destroy(DestroyArgs),
    /// Show running sandbox instances
    Status,
    /// Clean up sandboxes left behind by a CLI that was killed
    Gc(GcArgs),
    /// Manage named configuration profiles
    Config(ConfigArgs),
    /// Browse, apply and publish settings templates
    Template(TemplateArgs),
    /// Pick from your current setup — settings, instructions, hook scripts — and publish it as a
    /// template or into an organization's configuration
    Publish(PublishArgs),
    /// The organization whose settings apply to a project
    Org(OrgArgs),
    /// Log in to Sandseal via browser
    Login(LoginArgs),
    /// Log out and remove stored credentials
    Logout,
    /// Show current login status
    Whoami,
    /// Connect to a remote session via relay
    Connect(ConnectArgs),
    /// Pair this device with a browser session
    Pair(PairArgs),
    /// Run Claude Code and bridge output to a remote session
    Chat(ChatArgs),
    /// Memory bridge used inside the sandbox (MCP server and recall hook)
    Memory(MemoryArgs),
    /// Clipboard bridge client used inside the sandbox (what the `xclip` stand-in runs)
    #[command(hide = true, disable_help_flag = true)]
    Clipboard(ClipboardArgs),
    /// Share this machine's clipboard with sandboxes on remote hosts you reach over SSH
    ClipboardShare(ClipboardShareArgs),
    /// Update Sandseal to the latest release
    Update(UpdateArgs),
}

#[derive(Parser)]
pub struct PublishArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Publish this bundle (from `sandseal config export`) as it is, without picking
    #[arg(long)]
    pub from: Option<PathBuf>,

    /// Publish as a template of this name
    #[arg(long, conflicts_with = "layer")]
    pub template: Option<String>,

    /// The organization: its template with --template, its configuration with --layer
    #[arg(long)]
    pub org: Option<String>,

    /// Add to the organization's configuration: under members' settings (defaults) or over them (enforced)
    #[arg(long, value_parser = ["defaults", "enforced"], requires = "org")]
    pub layer: Option<String>,

    /// One line shown in template listings
    #[arg(long, requires = "template")]
    pub description: Option<String>,

    /// Overwrite the template; for an organization, replace its layer and instructions instead of adding to them
    #[arg(long)]
    pub replace: bool,

    /// API server URL
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct OrgArgs {
    #[command(subcommand)]
    pub command: OrgCommand,
}

#[derive(Subcommand)]
pub enum OrgCommand {
    /// Show which organization's settings apply to a project, and what they set
    Status(OrgStatusArgs),
}

#[derive(Parser)]
pub struct OrgStatusArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// API server URL
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct TemplateArgs {
    #[command(subcommand)]
    pub command: TemplateCommand,

    /// Project directory (defaults to current directory)
    #[arg(long, global = true, default_value = ".")]
    pub path: PathBuf,

    /// API server URL
    #[arg(long, global = true, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Subcommand)]
pub enum TemplateCommand {
    /// List the templates you can apply: curated, yours and your organizations'
    List {
        /// Only templates whose name or description contains this
        query: Option<String>,
    },
    /// Print a template's settings and instructions
    Show(TemplateTarget),
    /// Fill in the project's .sandseal/ from a template — pick the parts at a terminal — keeping
    /// everything already set
    Apply(TemplateApplyArgs),
    /// Publish the project's .sandseal/settings.json, instructions.md and hook scripts as a
    /// template (`sandseal publish` picks from every layer instead)
    Publish(TemplatePublishArgs),
}

/// Which template a command means.
#[derive(Parser)]
pub struct TemplateTarget {
    /// `<name>`, or `<org>/<name>` for an organization's template
    pub name: String,

    /// When your own template and a curated one share the name: which one
    #[arg(long, value_parser = ["private", "curated"])]
    pub scope: Option<String>,
}

#[derive(Parser)]
pub struct TemplateApplyArgs {
    #[command(flatten)]
    pub target: TemplateTarget,

    /// Save it as a profile in ~/.sandseal/profiles/ instead; a profile overrides the project
    #[arg(long)]
    pub as_profile: bool,

    /// With --as-profile: make it the project's active profile
    #[arg(long, requires = "as_profile")]
    pub activate: bool,

    /// With --as-profile: overwrite a profile of the same name
    #[arg(long, requires = "as_profile")]
    pub force: bool,

    /// Let the template's host hooks (setupHost, cleanupHost) run without asking
    #[arg(long)]
    pub trust_host_hooks: bool,

    /// Apply every part of the template without asking which (what a script always does)
    #[arg(long)]
    pub all: bool,
}

#[derive(Parser)]
pub struct TemplatePublishArgs {
    /// Template name: lowercase letters, digits, '-' and '_'
    pub name: String,

    /// Publish into this organization instead of privately (owners and admins only)
    #[arg(long)]
    pub org: Option<String>,

    /// One line shown in listings
    #[arg(long)]
    pub description: Option<String>,

    /// Overwrite your existing template of the same name
    #[arg(long)]
    pub replace: bool,
}

#[derive(Parser)]
pub struct GcArgs {
    /// Report what would be cleaned up without touching anything
    #[arg(long)]
    pub dry_run: bool,
}

#[derive(Parser)]
pub struct UpdateArgs {
    /// Install a specific version instead of the latest (also downgrades)
    #[arg(long = "version", value_name = "X.Y.Z")]
    pub version: Option<String>,
}

#[derive(Parser)]
pub struct MemoryArgs {
    #[command(subcommand)]
    pub command: MemoryCommand,
}

#[derive(Subcommand)]
pub enum MemoryCommand {
    /// Retrieve relevant notes for a prompt (UserPromptSubmit hook entry point)
    Recall(MemoryRecallArgs),
    /// Serve the memory tools to the agent as a local MCP server over stdio
    Mcp(MemoryMcpArgs),
}

#[derive(Parser)]
pub struct MemoryRecallArgs {
    /// Read the hook payload as JSON from stdin
    #[arg(long)]
    pub stdin: bool,

    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct ClipboardArgs {
    /// xclip-style arguments, e.g. `-selection clipboard -t image/png -o`
    #[arg(trailing_var_arg = true, allow_hyphen_values = true, num_args = 0..)]
    pub args: Vec<String>,
}

#[derive(Parser)]
pub struct ClipboardShareArgs {
    /// Without a subcommand: serve the clipboard in the foreground until Ctrl+C
    #[command(subcommand)]
    pub command: Option<ClipboardShareCommand>,
}

#[derive(Subcommand)]
pub enum ClipboardShareCommand {
    /// Paste from this machine in sandboxes on HOST: sets up the SSH forward, the remote's
    /// half and (macOS) a background service
    Setup {
        /// The host as you SSH to it (an alias from ~/.ssh/config works)
        host: String,
    },
    /// Undo setup for HOST
    Remove { host: String },
}

#[derive(Parser)]
pub struct MemoryMcpArgs {
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct StartArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Force rebuild the Docker image
    #[arg(short, long)]
    pub rebuild: bool,

    /// Configuration profile to apply (overrides the active one)
    #[arg(long)]
    pub profile: Option<String>,

    /// Ignore the active configuration profile for this run
    #[arg(long, conflicts_with = "profile")]
    pub no_profile: bool,

    /// Expose sandbox as a remote session via relay
    #[arg(long)]
    pub remote: bool,

    /// API server URL (for --remote)
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,

    /// Run without a terminal: no TTY or stdin in the sandbox, only the agent's output on
    /// stdout (the CLI's own goes to stderr) and its exit code as ours
    #[arg(long, conflicts_with = "remote")]
    pub headless: bool,

    /// Arguments passed through to the agent CLI (after --)
    #[arg(last = true)]
    pub agent_args: Vec<String>,
}

#[derive(Parser)]
pub struct BuildArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Configuration profile to apply (overrides the active one)
    #[arg(long)]
    pub profile: Option<String>,

    /// Ignore the active configuration profile for this build
    #[arg(long, conflicts_with = "profile")]
    pub no_profile: bool,

    /// API server URL, asked for the organization settings that apply to the project
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct ConfigArgs {
    #[command(subcommand)]
    pub command: ConfigCommand,

    /// Project directory the active profile applies to
    #[arg(long, global = true, default_value = ".")]
    pub path: PathBuf,

    /// API server URL, asked for the organization settings that apply to the project
    #[arg(long, global = true, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Subcommand)]
pub enum ConfigCommand {
    /// List available profiles
    List,
    /// Set the active profile
    Set(ConfigSetArgs),
    /// Clear the active profile
    Unset(ConfigScopeArgs),
    /// Print a profile's contents
    Show(ConfigNameArgs),
    /// Create a new profile
    Create(ConfigCreateArgs),
    /// Delete a profile
    Delete(ConfigDeleteArgs),
    /// Open a profile in $EDITOR
    Edit(ConfigNameArgs),
    /// Print the effective settings after merging all layers
    Effective(ConfigEffectiveArgs),
    /// Write your whole setup — settings, instructions, hook scripts — as one bundle that
    /// `sandseal publish --from` reads
    Export(ConfigExportArgs),
}

#[derive(Parser)]
pub struct ConfigExportArgs {
    /// Write it to this file instead of printing it
    #[arg(long, short)]
    pub out: Option<PathBuf>,
}

#[derive(Parser)]
pub struct ConfigSetArgs {
    /// Profile name
    pub name: String,

    /// Set for every project on this machine instead of just this one
    #[arg(short, long)]
    pub global: bool,
}

#[derive(Parser)]
pub struct ConfigScopeArgs {
    /// Clear the machine-wide setting instead of this project's
    #[arg(short, long)]
    pub global: bool,
}

#[derive(Parser)]
pub struct ConfigNameArgs {
    /// Profile name (defaults to the active profile)
    pub name: Option<String>,
}

#[derive(Parser)]
pub struct ConfigCreateArgs {
    /// Profile name
    pub name: String,

    /// Copy an existing profile as the starting point
    #[arg(long)]
    pub from: Option<String>,

    /// Make the new profile active for this project
    #[arg(long)]
    pub activate: bool,
}

#[derive(Parser)]
pub struct ConfigDeleteArgs {
    /// Profile name
    pub name: String,
}

#[derive(Parser)]
pub struct ConfigEffectiveArgs {
    /// Use this profile instead of the active one
    #[arg(long)]
    pub profile: Option<String>,

    /// Ignore the active profile
    #[arg(long, conflicts_with = "profile")]
    pub no_profile: bool,
}

#[derive(Parser)]
pub struct DestroyArgs {
    /// Project directory (defaults to current directory). Use --all to destroy everything.
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Destroy all sandboxes
    #[arg(long)]
    pub all: bool,
}

#[derive(Parser)]
pub struct LoginArgs {
    /// API server URL
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct ConnectArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// API server URL
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Parser)]
pub struct PairArgs {
    /// Pairing mode
    #[command(subcommand)]
    pub mode: PairMode,

    /// API server URL
    #[arg(long, global = true, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}

#[derive(Subcommand)]
pub enum PairMode {
    /// Pair via QR code — display URL for browser to scan
    Qr,
    /// Pair via password — display password for manual entry
    Password,
}

#[derive(Parser)]
pub struct ChatArgs {
    /// Project directory (defaults to current directory)
    #[arg(default_value = ".")]
    pub path: PathBuf,

    /// Prompt to send to Claude Code
    #[arg(short, long)]
    pub prompt: String,

    /// API server URL
    #[arg(long, env = "SANDSEAL_API_URL")]
    pub api_url: Option<String>,
}
