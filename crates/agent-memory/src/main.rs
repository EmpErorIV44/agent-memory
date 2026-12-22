mod backup;
mod bootstrap;
mod config;
mod daemon;
mod daemon_ipc;
mod daemon_watch;
mod doctor;
mod git_evidence;
mod git_runtime;
mod git_status;
mod git_sync;
mod health;
mod mcp;
mod model_install;
mod review;
mod semantic;
mod semantic_diagnostics;

use std::path::PathBuf;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use memory_sqlite::Store;
use review::ReviewDisposition;

#[derive(Parser)]
#[command(version, about = "Search local Markdown by project")]
struct Cli {
    #[arg(long, global = true, default_value = "agent-memory.sqlite")]
    database: PathBuf,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Install and inspect a local semantic model.
    Model {
        #[command(subcommand)]
        command: ModelCommand,
    },
    /// Flag Markdown for review and record review outcomes.
    Review {
        #[command(subcommand)]
        command: ReviewCommand,
    },
    /// Coordinate temporary work across sessions sharing this database.
    Work {
        #[command(subcommand)]
        command: WorkCommand,
    },
    /// Aggregate local memory checks; unavailable checks are reported explicitly.
    Health {
        #[arg(long)]
        project: String,
        /// Owner-authorized PROJECT:ALIAS=PATH mapping (repeatable).
        #[arg(long)]
        evidence_repository: Vec<String>,
    },
    /// Describe this CLI process. Use memory_runtime_info for a connected MCP process.
    RuntimeInfo {
        #[arg(long)]
        project: String,
    },
    /// Merge notes into an existing target and repair inbound links. Preview first.
    Merge {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        target: String,
        /// Path to retire (repeatable).
        #[arg(long = "source", required = true)]
        sources: Vec<String>,
        /// File containing the complete, author-resolved destination Markdown.
        #[arg(long)]
        content_file: PathBuf,
        #[arg(long)]
        expected_plan_hash: Option<String>,
    },
    /// Preview or apply a hash-guarded create/update batch in one source.
    BatchWrite {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        /// JSON array of {path, content, expected_hash?}, max 50 edits / 4 MiB content.
        #[arg(long)]
        edits_file: PathBuf,
        #[arg(long)]
        expected_plan_hash: Option<String>,
    },
    /// Resume an interrupted batch without refreshing a possibly inconsistent index.
    BatchWriteResume {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        operation_id: String,
    },
    /// Discover durable batch journals independently of the index.
    BatchWriteOperations {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
    },
    /// Load full accepted baseline notes, optional task context and freshness (compact JSON).
    Bootstrap {
        #[arg(long)]
        project: String,
        #[arg(long, default_value_t = bootstrap::DEFAULT_MAX_BYTES)]
        max_bytes: usize,
        /// Maximum matching task preferences read in full (0..20).
        #[arg(long, default_value_t = bootstrap::DEFAULT_PREFERENCE_LIMIT)]
        preference_limit: usize,
        /// Contact Git remotes; cached freshness is used by default. Never pulls.
        #[arg(long)]
        fetch: bool,
        /// Owner-configured local Git evidence mapping, PROJECT:ALIAS=PATH.
        #[arg(long)]
        evidence_repository: Vec<String>,
        task: Option<String>,
    },
    /// Assemble task context within a compact UTF-8 JSON byte budget.
    Context {
        #[arg(long)]
        project: String,
        #[arg(
            long = "max-bytes",
            visible_alias = "max-tokens",
            default_value_t = 4000
        )]
        max_tokens: usize,
        /// Return the unchanged context and diagnostics outside its byte budget.
        #[arg(long)]
        explain: bool,
        /// Local lexical retrieval or hybrid retrieval with --model-dir.
        #[arg(long, value_enum, default_value = "lexical")]
        mode: review::ContextMode,
        /// Maximum relation hops in either direction (0..3).
        #[arg(long, default_value_t = 1)]
        relation_depth: usize,
        /// Owner-provided local embedding model directory for hybrid retrieval.
        #[arg(long)]
        model_dir: Option<PathBuf>,
        /// Owner-configured local Git evidence mapping, PROJECT:ALIAS=PATH.
        #[arg(long)]
        evidence_repository: Vec<String>,
        task: String,
    },
    /// Diagnose explicit contradictions, supersession conflicts and relation cycles.
    Contradictions {
        #[arg(long)]
        project: String,
        /// Analyze selected claims using the owner-configured local Ollama model.
        #[arg(long)]
        semantic_task: Option<String>,
    },
    /// Create or verify a portable owner backup of registered memory sources.
    Backup {
        #[command(subcommand)]
        command: BackupCommand,
    },
    /// Restore a verified backup into a new directory; existing data is never replaced.
    Restore {
        #[arg(long)]
        archive: PathBuf,
        #[arg(long)]
        destination: PathBuf,
    },
    /// Maintain the local index in the background and serve private local control requests.
    Daemon {
        #[command(subcommand)]
        command: DaemonCommand,
    },
    /// Collect active knowledge whose local Git evidence changed or disappeared.
    ReviewQueue {
        #[arg(long)]
        project: String,
        /// Also include records whose Git evidence could not be checked.
        #[arg(long)]
        include_unknown: bool,
        /// Owner-authorized PROJECT:ALIAS=PATH mapping (repeatable).
        #[arg(long)]
        evidence_repository: Vec<String>,
    },
    /// List durable rename operations without requiring a healthy Markdown index.
    RenameOperations {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
    },
    /// Resume a journaled rename, refusing to overwrite intervening edits.
    RenameResume {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        operation_id: String,
    },
    /// Compare Git evidence against raw local working-tree files; never fetch or run tests.
    VerifyEvidence {
        #[arg(long)]
        project: String,
        #[arg(long)]
        memory_id: String,
        /// Owner-authorized PROJECT:ALIAS=PATH mapping (repeatable).
        #[arg(long)]
        evidence_repository: Vec<String>,
    },
    /// Diagnose broken or stale note links in readable project sources.
    LinkDiagnostics {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: Option<i64>,
        #[arg(long, requires = "source_id")]
        path: Option<String>,
    },
    /// Preview note deletion. Apply only a reviewed, unblocked plan with --allow-delete.
    Delete {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long, requires = "allow_delete")]
        expected_plan_hash: Option<String>,
        #[arg(long, requires = "expected_plan_hash")]
        allow_delete: bool,
    },
    /// Recreate a missing Markdown file from history, refusing any occupied path.
    RestoreDeleted {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        revision_id: String,
    },
    /// Preview a rename and link repairs; pass the reviewed plan hash to apply.
    Rename {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        from: String,
        #[arg(long)]
        to: String,
        #[arg(long)]
        expected_plan_hash: Option<String>,
    },
    /// Compare local memory to upstream; --fetch contacts the remote.
    GitFreshness {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        fetch: bool,
    },
    /// Fetch and fast-forward clean writable memory, then index the project.
    GitPull {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
    },
    /// Diagnose a registered project or scan an Obsidian vault without modifying it.
    #[command(group(clap::ArgGroup::new("doctor_target").required(true).args(["project", "vault"])))]
    Doctor {
        /// Check an existing database and its registered sources.
        #[arg(long)]
        project: Option<String>,
        /// Preview indexing a vault directory without opening SQLite.
        #[arg(long, value_name = "PATH")]
        vault: Option<PathBuf>,
    },
    /// Read the last persisted Git synchronization attempt (does not contact the remote).
    GitSyncStatus {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
    },
    /// Serve MCP tools over stdin/stdout for explicitly allowed projects.
    Mcp {
        /// Output one JSON representation, or both for legacy clients.
        #[arg(long, value_enum, default_value = "structured")]
        response_format: mcp::ResponseFormat,
        #[arg(long, required = true)]
        project: Vec<String>,
        /// Enable memory_write (also requires a writable source binding).
        #[arg(long)]
        allow_write: bool,
        /// Separately enable applying reviewed deletion plans to writable sources.
        #[arg(long, requires = "allow_write")]
        allow_delete: bool,
        /// Enable temporary work registration, renewal and completion; independent of note writes.
        #[arg(long)]
        allow_coordination: bool,
        #[arg(long, value_enum, default_value = "confirm")]
        write_policy: mcp::WritePolicy,
        /// Opt in writable source IDs for automatic Git commit and push.
        #[arg(long)]
        git_sync_source: Vec<i64>,
        /// Also sync an opted-in source after each saved MCP write or restore.
        #[arg(long)]
        git_sync_after_write: bool,
        /// Interval in seconds; otherwise AGENT_MEMORY_GIT_SYNC_INTERVAL_SECS or 900.
        #[arg(long)]
        git_sync_interval_secs: Option<u64>,
        /// Authorize local Git evidence access: PROJECT:ALIAS=PATH (repeatable).
        #[arg(long)]
        evidence_repository: Vec<String>,
        /// Enable local semantic/hybrid search with owner-provided multilingual E5-small model files.
        #[arg(long)]
        semantic_model_dir: Option<PathBuf>,
    },
    /// Commit and push visible Markdown in an explicitly writable Git source.
    GitSync {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
    },
    Init,
    /// Export owner-controlled project/source registrations outside the search index.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Restore registrations and the complete index from an explicit owner config.
    Rebuild {
        #[arg(long)]
        config: PathBuf,
    },
    /// Inspect structured project knowledge projected from Markdown frontmatter.
    Memory {
        #[command(subcommand)]
        command: MemoryCommand,
    },
    /// Inspect durable Markdown revisions or restore one as a new guarded write.
    History {
        #[command(subcommand)]
        command: HistoryCommand,
    },
    /// Save complete Markdown from a file; source write permission is required.
    Write {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        content_file: PathBuf,
        #[arg(long)]
        expected_hash: Option<String>,
        /// Maintain frontmatter created/updated dates using the current UTC day.
        #[arg(long)]
        stamp_metadata: bool,
    },
    Project {
        #[command(subcommand)]
        command: ProjectCommand,
    },
    Source {
        #[command(subcommand)]
        command: SourceCommand,
    },
    Index {
        #[arg(long)]
        project: String,
    },
    /// Find up to three current articles before creating a note. Never writes Markdown.
    WritePreflight {
        #[arg(long)]
        project: String,
        /// Component, task and version in ordinary words.
        topic: String,
    },
    Search {
        /// Include superseded/deprecated notes, overriding the project default.
        #[arg(long, conflicts_with = "current_only")]
        include_archive: bool,
        /// Exclude superseded/deprecated notes. An explicit status takes precedence.
        #[arg(long)]
        current_only: bool,
        /// Keep the best chunk per document before applying the limit.
        #[arg(long)]
        group_by_document: bool,
        #[arg(long)]
        project: String,
        #[arg(long, value_parser = ["fact", "decision", "implementation", "constraint"])]
        kind: Option<String>,
        #[arg(long, value_parser = ["planned", "implemented", "accepted", "superseded", "deprecated"])]
        status: Option<String>,
        /// Maximum number of results (1–50).
        #[arg(long, default_value_t = 50, value_parser = clap::value_parser!(u8).range(1..=50))]
        limit: u8,
        /// Treat the entire query as a literal token phrase; operators become ordinary text.
        #[arg(long)]
        literal: bool,
        /// Query interpretation: FTS, natural words, or opt-in local E5 semantic/hybrid.
        #[arg(long, default_value = "fts", value_parser = ["fts", "natural", "semantic", "hybrid"])]
        mode: String,
        /// Owner-provided multilingual E5-small model directory for semantic/hybrid mode.
        #[arg(long)]
        model_dir: Option<PathBuf>,
        /// Minimum normalized document word coverage (0..=1); requires natural mode.
        #[arg(long)]
        min_coverage: Option<f64>,
        /// Print {"hits": [...]} with paths, line numbers and document hashes.
        #[arg(long)]
        json: bool,
        /// Print unique source-relative paths, one per line, in search order.
        #[arg(long, conflicts_with = "json")]
        paths_only: bool,
        /// Include actual ranking diagnostics in JSON output.
        #[arg(long, conflicts_with = "paths_only")]
        explain: bool,
        query: String,
    },
}

#[derive(Clone, Copy, clap::ValueEnum)]
enum ModelName {
    #[value(name = "e5-small")]
    E5Small,
}

#[derive(Subcommand)]
enum ModelCommand {
    /// Download and install a verified model and local CPU runtime.
    Install { name: ModelName },
    /// Verify locally installed files without contacting the network.
    Status {
        name: ModelName,
        /// Also run local inference to check runtime compatibility.
        #[arg(long)]
        probe: bool,
    },
}

#[derive(Subcommand)]
enum ReviewCommand {
    /// Flag a Markdown document for review.
    Mark {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        reason: String,
    },
    /// List open reviews, optionally including recorded outcomes.
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        include_resolved: bool,
    },
    /// Close a review with the result of checking the document.
    Resolve {
        #[arg(long)]
        project: String,
        #[arg(long)]
        review_id: i64,
        #[arg(long, value_enum)]
        outcome: ReviewDisposition,
        #[arg(long)]
        result: String,
        /// SHA-256 of the document reviewed, or of the replacement for replaced.
        #[arg(long)]
        expected_hash: String,
        #[arg(long, requires = "replacement_path")]
        replacement_source_id: Option<i64>,
        #[arg(long, requires = "replacement_source_id")]
        replacement_path: Option<String>,
    },
}

#[derive(Subcommand)]
enum WorkCommand {
    /// Register work and return its private owner token plus advisory overlaps.
    Register {
        #[arg(long)]
        project: String,
        #[arg(long)]
        session: String,
        #[arg(long)]
        task: String,
        /// area:label or repo:alias:relative/path; repeat for multiple scopes.
        #[arg(long = "scope", required = true)]
        scopes: Vec<String>,
        #[arg(long, default_value_t = 1800)]
        ttl_secs: u64,
    },
    /// Extend an active registration; expired work cannot be revived.
    Renew {
        #[arg(long)]
        project: String,
        #[arg(long)]
        work_id: String,
        #[arg(long)]
        owner_token: String,
        #[arg(long, default_value_t = 1800)]
        ttl_secs: u64,
    },
    /// Finish active work and publish a short result for other sessions.
    Finish {
        #[arg(long)]
        project: String,
        #[arg(long)]
        work_id: String,
        #[arg(long)]
        owner_token: String,
        #[arg(long)]
        result: String,
    },
    /// List active work, optionally including retained finished and expired work.
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        include_inactive: bool,
        #[arg(long, default_value_t = 20)]
        limit: usize,
        #[arg(long, default_value_t = 0)]
        offset: usize,
    },
}

#[derive(Subcommand)]
enum BackupCommand {
    /// Save Markdown, durable history, operation journals and portable registrations.
    Create {
        #[arg(long)]
        output: PathBuf,
    },
    /// Check the manifest and all payload checksums without opening an index.
    Verify {
        #[arg(long)]
        archive: PathBuf,
    },
}

#[derive(Subcommand)]
enum ProjectCommand {
    Create { name: String },
}

#[derive(Subcommand)]
enum DaemonCommand {
    /// Run in the foreground; use a service manager to keep it in the background.
    Run {
        #[arg(long, required = true)]
        project: Vec<String>,
        #[arg(long, default_value_t = 500, value_parser = clap::value_parser!(u64).range(20..=60000))]
        poll_interval_ms: u64,
        #[arg(long, default_value_t = 30, value_parser = clap::value_parser!(u64).range(1..=86400))]
        reconcile_interval_secs: u64,
    },
    /// Read the live daemon status for this database without opening SQLite.
    Status,
    /// Ask the daemon to stop after its current operation.
    Stop,
}

#[derive(Subcommand)]
enum ConfigCommand {
    Export {
        /// Write a new JSON file. Omit to print JSON to stdout.
        #[arg(long)]
        output: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum MemoryCommand {
    /// Create or update a structured knowledge note from a JSON edit.
    WriteKnowledge {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        edit_file: PathBuf,
        #[arg(long)]
        expected_hash: Option<String>,
    },
    Changes {
        #[arg(long)]
        project: String,
        #[arg(long)]
        since: Option<String>,
    },
    GetMany {
        #[arg(long)]
        project: String,
        /// JSON array of source_id/path/content_hash selectors.
        #[arg(long)]
        documents_file: PathBuf,
        #[arg(long, default_value_t = 65536)]
        max_bytes: usize,
    },
    List {
        /// Include full records with evidence and relations instead of compact summaries.
        #[arg(long)]
        full: bool,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        status: Option<String>,
        #[arg(long)]
        tag: Option<String>,
        #[arg(long)]
        source_id: Option<i64>,
        /// Opt in paged envelope, maximum 200 entries.
        #[arg(long)]
        limit: Option<usize>,
        #[arg(long)]
        offset: Option<usize>,
        #[arg(long)]
        project: String,
    },
    Get {
        #[arg(long)]
        project: String,
        id: String,
    },
}

#[derive(Subcommand)]
enum HistoryCommand {
    List {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        /// Include previous paths and revisions from completed rename journals.
        #[arg(long)]
        follow_renames: bool,
    },
    Get {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        revision_id: String,
    },
    Restore {
        #[arg(long)]
        project: String,
        #[arg(long)]
        source_id: i64,
        #[arg(long)]
        path: String,
        #[arg(long)]
        revision_id: String,
        /// Current complete-document SHA-256; restoration never force-overwrites.
        #[arg(long)]
        expected_hash: String,
        /// Allow a revision from a confirmed earlier path of this document.
        #[arg(long)]
        follow_renames: bool,
    },
}

#[derive(Subcommand)]
enum SourceCommand {
    List {
        #[arg(long)]
        project: String,
    },
    Add {
        #[arg(long)]
        project: String,
        path: PathBuf,
        /// Allow writes for this project/source binding. Re-register without this flag to revoke.
        #[arg(long)]
        write: bool,
    },
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    if let Command::Model { command } = &cli.command {
        let status = match command {
            ModelCommand::Install {
                name: ModelName::E5Small,
            } => model_install::install()?,
            ModelCommand::Status {
                name: ModelName::E5Small,
                probe,
            } => {
                if *probe {
                    model_install::status_with_probe()?
                } else {
                    model_install::status()?
                }
            }
        };
        println!("{}", serde_json::to_string_pretty(&status)?);
        return Ok(());
    }
    // Verification and restore must work even when the original index is gone.
    if let Command::Backup { command } = &cli.command {
        let report = match command {
            BackupCommand::Create { output } => backup::create(&cli.database, output)?,
            BackupCommand::Verify { archive } => backup::verify(archive)?,
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if let Command::Restore {
        archive,
        destination,
    } = &cli.command
    {
        let report = backup::restore(archive, destination)?;
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }
    if let Command::Daemon { command } = cli.command {
        return match command {
            DaemonCommand::Run {
                project,
                poll_interval_ms,
                reconcile_interval_secs,
            } => {
                daemon::run(
                    cli.database,
                    project,
                    poll_interval_ms,
                    reconcile_interval_secs,
                )
                .await
            }
            DaemonCommand::Status => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&daemon_ipc::request(
                        &cli.database,
                        "status",
                        None
                    )?)?
                );
                Ok(())
            }
            DaemonCommand::Stop => {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&daemon_ipc::request(
                        &cli.database,
                        "stop",
                        None
                    )?)?
                );
                Ok(())
            }
        };
    }
    if let Command::Doctor { project, vault } = &cli.command {
        let report = if let Some(vault) = vault {
            doctor::run_vault(vault)
        } else {
            doctor::run(&cli.database, project.as_deref().expect("doctor target"))?
        };
        println!("{}", serde_json::to_string_pretty(&report)?);
        anyhow::ensure!(
            report["healthy"] == true,
            "Doctor found errors; see the report above"
        );
        return Ok(());
    }
    if let Command::Mcp {
        response_format,
        project,
        allow_write,
        allow_delete,
        allow_coordination,
        write_policy,
        git_sync_source,
        git_sync_after_write,
        git_sync_interval_secs,
        evidence_repository,
        semantic_model_dir,
    } = cli.command
    {
        return mcp::run(
            cli.database,
            project,
            mcp::Permissions {
                allow_write,
                allow_delete,
                allow_coordination,
            },
            write_policy,
            git_runtime::Options {
                source_ids: git_sync_source,
                after_write: git_sync_after_write,
                interval_secs: git_sync_interval_secs,
            },
            evidence_repository,
            mcp::RuntimeOptions {
                response_format,
                semantic_model_dir,
            },
        )
        .await;
    }
    // Parse and validate the complete owner config before opening/creating the DB.
    let rebuild_config = match &cli.command {
        Command::Rebuild { config } => Some(config::load(config)?),
        _ => None,
    };
    let mut store = Store::open(&cli.database)?;
    match cli.command {
        Command::Work { command } => {
            let value = match command {
                WorkCommand::Register {
                    project,
                    session,
                    task,
                    scopes,
                    ttl_secs,
                } => store.work_register(&project, &session, &task, &scopes, ttl_secs)?,
                WorkCommand::Renew {
                    project,
                    work_id,
                    owner_token,
                    ttl_secs,
                } => store.work_renew(&project, &work_id, &owner_token, ttl_secs)?,
                WorkCommand::Finish {
                    project,
                    work_id,
                    owner_token,
                    result,
                } => store.work_finish(&project, &work_id, &owner_token, &result)?,
                WorkCommand::List {
                    project,
                    include_inactive,
                    limit,
                    offset,
                } => store.work_list(&project, include_inactive, limit, offset)?,
            };
            println!("{}", serde_json::to_string_pretty(&value)?);
        }
        Command::RuntimeInfo { project } => {
            let sources = store.sources(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&serde_json::json!({
                    "mode":"cli", "scope":"this_process_only", "version":env!("CARGO_PKG_VERSION"),
                    "pid":std::process::id(), "project":project,
                    "sources":sources.iter().map(|s| serde_json::json!({"source_id":s.source_id,"can_write":s.can_write})).collect::<Vec<_>>(),
                    "mcp_runtime":null,
                    "warning":"This is a new CLI process, not a connected MCP server. Call memory_runtime_info through the intended connection."
                }))?
            );
        }
        Command::Health {
            project,
            evidence_repository,
        } => {
            let repositories = git_evidence::Repositories::new(
                evidence_repository,
                &std::collections::HashSet::from([project.clone()]),
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(&health::report(
                    &mut store,
                    &repositories,
                    &project
                )?)?
            );
        }
        Command::Merge {
            project,
            source_id,
            target,
            sources,
            content_file,
            expected_plan_hash,
        } => {
            anyhow::ensure!(
                std::fs::metadata(&content_file)?.len() <= 1024 * 1024,
                "content exceeds 1 MiB"
            );
            let result = store.merge(
                &project,
                source_id,
                &target,
                &sources,
                &std::fs::read_to_string(content_file)?,
                expected_plan_hash.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::BatchWrite {
            project,
            source_id,
            edits_file,
            expected_plan_hash,
        } => {
            anyhow::ensure!(
                std::fs::metadata(&edits_file)?.len() <= 32 * 1024 * 1024,
                "edits file exceeds 32 MiB"
            );
            let edits: Vec<memory_sqlite::BatchEdit> =
                serde_json::from_slice(&std::fs::read(edits_file)?)?;
            let result = if let Some(hash) = expected_plan_hash {
                serde_json::to_value(store.batch_apply(&project, source_id, edits, &hash)?)?
            } else {
                serde_json::to_value(store.batch_preview(&project, source_id, edits)?)?
            };
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::BatchWriteResume {
            project,
            source_id,
            operation_id,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.batch_resume(
                    &project,
                    source_id,
                    &operation_id
                )?)?
            );
        }
        Command::BatchWriteOperations { project, source_id } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.batch_operations(&project, source_id)?)?
            );
        }
        Command::Bootstrap {
            project,
            task,
            max_bytes,
            fetch,
            preference_limit,
            evidence_repository,
        } => {
            let repositories = git_evidence::Repositories::new(
                evidence_repository,
                &std::collections::HashSet::from([project.clone()]),
            )?;
            println!(
                "{}",
                serde_json::to_string(&bootstrap::run(
                    &mut store,
                    &repositories,
                    &project,
                    task.as_deref(),
                    max_bytes,
                    fetch,
                    preference_limit
                )?)?
            );
        }
        Command::Context {
            project,
            task,
            max_tokens,
            explain,
            mode,
            relation_depth,
            model_dir,
            evidence_repository,
        } => {
            let options = memory_sqlite::ContextOptions {
                max_tokens,
                explain,
                relation_depth,
                hybrid_hits: None,
            };
            options.validate(&task)?;
            let repositories = git_evidence::Repositories::new(
                evidence_repository,
                &std::collections::HashSet::from([project.clone()]),
            )?;
            let provider = match mode {
                review::ContextMode::Lexical => None,
                review::ContextMode::Hybrid => {
                    Some(semantic::SemanticProvider::load(model_dir.as_deref())?)
                }
            };
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string(&review::context(
                    &mut store,
                    &repositories,
                    &project,
                    &task,
                    options,
                    provider.as_ref(),
                )?)?
            );
        }
        Command::Contradictions {
            project,
            semantic_task,
        } => {
            store.index(&project)?;
            let report = match semantic_task {
                Some(task) => semantic_diagnostics::run(&store, &project, &task)?,
                None => store.contradiction_diagnostics(&project)?,
            };
            println!("{}", serde_json::to_string_pretty(&report)?);
        }
        Command::Backup { .. } | Command::Restore { .. } => unreachable!(),
        Command::Daemon { .. } => unreachable!(),
        Command::Review { command } => {
            let response = match command {
                ReviewCommand::Mark {
                    project,
                    source_id,
                    path,
                    reason,
                } => {
                    store.index(&project)?;
                    serde_json::to_value(store.review_mark(&project, source_id, &path, &reason)?)?
                }
                ReviewCommand::List {
                    project,
                    include_resolved,
                } => {
                    serde_json::json!({ "entries": store.review_marks(&project, include_resolved)? })
                }
                ReviewCommand::Resolve {
                    project,
                    review_id,
                    outcome,
                    result,
                    expected_hash,
                    replacement_source_id,
                    replacement_path,
                } => {
                    store.index(&project)?;
                    let replacement = replacement_source_id
                        .zip(replacement_path)
                        .map(|(source_id, path)| memory_sqlite::ReviewDocument { source_id, path });
                    serde_json::to_value(store.review_resolve(
                        &project,
                        review_id,
                        outcome.into(),
                        &result,
                        replacement,
                        &expected_hash,
                    )?)?
                }
            };
            println!("{}", serde_json::to_string_pretty(&response)?);
        }
        Command::ReviewQueue {
            project,
            include_unknown,
            evidence_repository,
        } => {
            let repositories = git_evidence::Repositories::new(
                evidence_repository,
                &std::collections::HashSet::from([project.clone()]),
            )?;
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&review::queue(
                    &store,
                    &repositories,
                    &project,
                    include_unknown,
                )?)?
            );
        }
        Command::RenameOperations { project, source_id } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.rename_operations(&project, source_id)?)?
            );
        }
        Command::RenameResume {
            project,
            source_id,
            operation_id,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.rename_resume(
                    &project,
                    source_id,
                    &operation_id
                )?)?
            );
        }
        Command::VerifyEvidence {
            project,
            memory_id,
            evidence_repository,
        } => {
            let repositories = git_evidence::Repositories::new(
                evidence_repository,
                &std::collections::HashSet::from([project.clone()]),
            )?;
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&repositories.verify(&store, &project, &memory_id)?)?
            );
        }
        Command::LinkDiagnostics {
            project,
            source_id,
            path,
        } => {
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.link_diagnostics(
                    &project,
                    source_id,
                    path.as_deref()
                )?)?
            );
        }
        Command::Delete {
            project,
            source_id,
            path,
            expected_plan_hash,
            allow_delete,
        } => {
            if let Some(hash) = expected_plan_hash {
                anyhow::ensure!(allow_delete, "deletion requires --allow-delete");
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &store.delete_apply(&project, source_id, &path, &hash)?
                    )?
                );
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &store.delete_preview(&project, source_id, &path)?
                    )?
                );
            }
        }
        Command::RestoreDeleted {
            project,
            source_id,
            path,
            revision_id,
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.restore_deleted(
                    &project,
                    source_id,
                    &path,
                    &revision_id
                )?)?
            );
        }
        Command::Rename {
            project,
            source_id,
            from,
            to,
            expected_plan_hash,
        } => {
            if let Some(hash) = expected_plan_hash {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &store.rename_apply(&project, source_id, &from, &to, &hash)?
                    )?
                );
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(
                        &store.rename_preview(&project, source_id, &from, &to)?
                    )?
                );
            }
        }
        Command::GitFreshness {
            project,
            source_id,
            fetch,
        } => {
            let source = store
                .sources(&project)?
                .into_iter()
                .find(|s| s.source_id == source_id)
                .context("Source not found or inaccessible")?;
            println!(
                "{}",
                serde_json::to_string_pretty(&git_sync::freshness(
                    std::path::Path::new(&source.root_path),
                    fetch
                )?)?
            );
        }
        Command::GitPull { project, source_id } => {
            let source = store
                .sources(&project)?
                .into_iter()
                .find(|s| s.source_id == source_id && s.can_write)
                .context("Source not found or write access denied")?;
            let freshness = git_sync::pull_source(std::path::Path::new(&source.root_path))?;
            let refresh = store.index(&project);
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"pulled":true,"freshness":freshness,"indexed":refresh.is_ok(),"index_error":refresh.err().map(|e|format!("{e:#}"))})
                )?
            );
        }
        Command::Doctor { .. } => unreachable!(),
        Command::GitSyncStatus { project, source_id } => {
            let source = store
                .sources(&project)?
                .into_iter()
                .find(|source| source.source_id == source_id)
                .context("Source not found or inaccessible")?;
            let status = git_status::read(std::path::Path::new(&source.root_path))?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &serde_json::json!({"source_id":source_id,"sync":status})
                )?
            );
        }
        Command::Mcp { .. } | Command::Model { .. } => unreachable!(),
        Command::GitSync { project, source_id } => {
            let source = store
                .sources(&project)?
                .into_iter()
                .find(|source| source.source_id == source_id && source.can_write)
                .context("Git sync requires a writable source in the selected project")?;
            git_sync::sync_source(std::path::Path::new(&source.root_path))?;
            println!(
                "{}",
                serde_json::json!({"status":"ok", "source_id":source_id})
            );
        }
        Command::Config {
            command: ConfigCommand::Export { output },
        } => config::export(&store.export_config()?, output.as_deref())?,
        Command::Rebuild { .. } => {
            let stats = store.rebuild_config(&rebuild_config.expect("validated rebuild config"))?;
            println!(
                "Rebuilt {}: added={} updated={} unchanged={} deleted={}",
                cli.database.display(),
                stats.added,
                stats.updated,
                stats.unchanged,
                stats.deleted
            );
        }
        Command::Memory {
            command:
                MemoryCommand::WriteKnowledge {
                    project,
                    source_id,
                    path,
                    edit_file,
                    expected_hash,
                },
        } => {
            let file = std::fs::File::open(&edit_file).context("open knowledge edit file")?;
            let edit = serde_json::from_reader(file).context("parse knowledge edit JSON")?;
            let result = store.write_knowledge(
                &project,
                source_id,
                &path,
                &edit,
                expected_hash.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::Memory {
            command: MemoryCommand::Changes { project, since },
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.changes(&project, since.as_deref())?)?
            );
        }
        Command::Memory {
            command:
                MemoryCommand::GetMany {
                    project,
                    documents_file,
                    max_bytes,
                },
        } => {
            anyhow::ensure!(
                std::fs::metadata(&documents_file)?.len() <= 1_048_576,
                "documents file exceeds 1 MiB"
            );
            let documents: Vec<memory_sqlite::DocumentSelector> =
                serde_json::from_slice(&std::fs::read(documents_file)?)?;
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.get_many(&project, &documents, max_bytes)?)?
            );
        }
        Command::Memory {
            command:
                MemoryCommand::List {
                    project,
                    full,
                    kind,
                    status,
                    tag,
                    source_id,
                    limit,
                    offset,
                },
        } => {
            store.index(&project)?;
            let paged = limit.is_some() || offset.is_some();
            let report = store.memory_list(
                &project,
                &memory_sqlite::MemoryListOptions {
                    kind,
                    status,
                    tag,
                    source_id,
                    limit,
                    offset,
                    include_details: full,
                },
            )?;
            println!(
                "{}",
                serde_json::to_string_pretty(if paged { &report } else { &report["memories"] })?
            );
        }
        Command::Memory {
            command: MemoryCommand::Get { project, id },
        } => {
            store.index(&project)?;
            let memory = store
                .get_memory(&project, &id)?
                .context("Memory not found or inaccessible")?;
            println!("{}", serde_json::to_string_pretty(&memory)?);
        }
        Command::History { command } => match command {
            HistoryCommand::List {
                project,
                source_id,
                path,
                follow_renames,
            } => {
                if follow_renames {
                    let (previous_paths, revisions) =
                        store.revision_history(&project, source_id, &path, true)?;
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &serde_json::json!({"previous_paths":previous_paths, "revisions":revisions})
                        )?
                    );
                } else {
                    println!(
                        "{}",
                        serde_json::to_string_pretty(
                            &store.list_revisions(&project, source_id, &path)?
                        )?
                    );
                }
            }
            HistoryCommand::Get {
                project,
                source_id,
                path,
                revision_id,
            } => {
                let revision = store
                    .get_revision(&project, source_id, &path, &revision_id)?
                    .context("Revision not found or inaccessible")?;
                println!("{}", serde_json::to_string_pretty(&revision)?);
            }
            HistoryCommand::Restore {
                project,
                source_id,
                path,
                revision_id,
                expected_hash,
                follow_renames,
            } => println!(
                "{}",
                serde_json::to_string_pretty(&store.restore_revision_with_renames(
                    &project,
                    source_id,
                    &path,
                    &revision_id,
                    &expected_hash,
                    follow_renames,
                )?)?
            ),
        },
        Command::Write {
            project,
            source_id,
            path,
            content_file,
            expected_hash,
            stamp_metadata,
        } => {
            let content = std::fs::read_to_string(content_file)?;
            let write = if stamp_metadata {
                Store::write_stamped
            } else {
                Store::write
            };
            let result = write(
                &mut store,
                &project,
                source_id,
                &path,
                &content,
                expected_hash.as_deref(),
            )?;
            println!("{}", serde_json::to_string_pretty(&result)?);
        }
        Command::Source {
            command: SourceCommand::List { project },
        } => {
            println!(
                "{}",
                serde_json::to_string_pretty(&store.sources(&project)?)?
            );
        }
        Command::Init => println!("Initialized {}", cli.database.display()),
        Command::Project {
            command: ProjectCommand::Create { name },
        } => {
            store.create_project(&name)?;
            println!("Created project {name}");
        }
        Command::Source {
            command:
                SourceCommand::Add {
                    project,
                    path,
                    write,
                },
        } => {
            let source_id = store.register_source(&project, &path, write)?;
            println!(
                "Registered {} for {project}: source_id={source_id} can_write={write}",
                path.display()
            );
        }
        Command::Index { project } => {
            let stats = store.index(&project)?;
            for warning in store.index_warnings(&project)? {
                eprintln!("Metadata warning: {}", serde_json::to_string(&warning)?);
            }
            println!(
                "added={} updated={} unchanged={} deleted={}",
                stats.added, stats.updated, stats.unchanged, stats.deleted
            );
        }
        Command::WritePreflight { project, topic } => {
            store.index(&project)?;
            println!(
                "{}",
                serde_json::to_string_pretty(&store.write_preflight(&project, &topic)?)?
            );
        }
        Command::Search {
            include_archive,
            current_only,
            group_by_document,
            project,
            query,
            kind,
            status,
            limit,
            literal,
            mode,
            model_dir,
            min_coverage,
            json,
            paths_only,
            explain,
        } => {
            let mut options =
                memory_sqlite::SearchOptions::from_filters(kind.as_deref(), status.as_deref())?;
            options.include_archive = (include_archive || current_only).then_some(include_archive);
            options.group_by_document = group_by_document;
            options.limit = usize::from(limit);
            options.literal = literal;
            options.explain = explain;
            options.min_coverage = min_coverage;
            let hits = match mode.as_str() {
                "semantic" | "hybrid" => {
                    let mode = if mode == "semantic" {
                        semantic::SemanticMode::Semantic
                    } else {
                        semantic::SemanticMode::Hybrid
                    };
                    let provider = semantic::SemanticProvider::load(model_dir.as_deref())?;
                    store.index(&project)?;
                    let search = provider.search(
                        &mut store,
                        &project,
                        &query,
                        &options,
                        mode,
                        options.limit,
                    )?;
                    if json || explain {
                        println!("{}", serde_json::to_string_pretty(&search)?);
                        return Ok(());
                    }
                    search.hits
                }
                _ => {
                    anyhow::ensure!(
                        model_dir.is_none(),
                        "--model-dir requires semantic/hybrid search"
                    );
                    options.mode = serde_json::from_value(serde_json::Value::String(mode))?;
                    if json || explain {
                        println!(
                            "{}",
                            serde_json::to_string_pretty(
                                &store.search_report(&project, &query, &options)?
                            )?
                        );
                        return Ok(());
                    }
                    store.search_filtered(&project, &query, &options)?
                }
            };
            if paths_only {
                let mut seen = std::collections::HashSet::new();
                for hit in hits {
                    if seen.insert(hit.path.clone()) {
                        println!("{}", hit.path);
                    }
                }
            } else {
                for successor in store.search_replacements(&project, &query, &options)? {
                    println!(
                        "{} -> {}",
                        successor["replaces"].as_str().unwrap_or_default(),
                        successor["path"].as_str().unwrap_or_default()
                    );
                }
                for hit in hits {
                    println!(
                        "{} [{}]",
                        hit.title,
                        hit.status.as_deref().unwrap_or("markdown")
                    );
                    println!(
                        "{}:{}-{}\n{}\n{}\n",
                        hit.path, hit.start_line, hit.end_line, hit.heading, hit.body
                    );
                }
            }
        }
    }
    Ok(())
}
