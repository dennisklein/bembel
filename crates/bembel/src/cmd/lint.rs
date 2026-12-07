//! `bembel lint ansible`. See `design/integrations#variable-namespace`.

use bembel_adapters::lint;

use super::Failure;

#[derive(Debug, Clone, clap::Args)]
pub struct LintArgs {
    #[command(subcommand)]
    pub command: LintCommand,
}

#[derive(Debug, Clone, clap::Subcommand)]
pub enum LintCommand {
    /// Check that Ansible files set no `bembel_*` variable.
    Ansible {
        /// Files or directories of an Ansible project.
        #[arg(required = true)]
        paths: Vec<std::path::PathBuf>,
    },
}

pub async fn run(args: LintArgs) -> Result<(), Failure> {
    let LintCommand::Ansible { paths } = args.command;
    for path in &paths {
        if !path.exists() {
            return Err(Failure::usage(format!("{} does not exist", path.display())));
        }
    }
    let report = lint::check(&paths);
    for (path, error) in &report.unreadable {
        eprintln!("{}: warning: not valid YAML: {error}", path.display());
    }
    for finding in &report.findings {
        eprintln!("{finding}");
    }
    let errors = report
        .findings
        .iter()
        .filter(|f| f.level == lint::Level::Error)
        .count();
    if report.fails() {
        return Err(format!("{errors} bembel_* names are set in the Ansible files").into());
    }
    Ok(())
}
