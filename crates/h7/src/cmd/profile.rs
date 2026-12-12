//! `h7 profile`: share config.toml, plugins/ and plugins.lock between machines through git.

use std::path::Path;
use std::process::ExitCode;

use h7_profile::git::Git;
use h7_profile::layout::Layout;
use h7_profile::profile::{self, ProfileStatus};

#[derive(Debug, clap::Subcommand)]
pub enum ProfileCommand {
    /// Make <home>/profile a git repository holding config.toml, plugins/ and plugins.lock.
    Init,
    /// Show where H7 reads its shareable files, and the profile's git state.
    Status,
    /// Clone a profile into <home>/profile (on a new machine).
    Clone { url: String },
    /// Fetch and fast-forward the profile; reports plugins.lock changes.
    Pull,
    /// Commit every change in the profile and push it.
    Push {
        /// Commit message.
        #[arg(short, long)]
        message: Option<String>,
    },
}

pub fn run(command: ProfileCommand) -> anyhow::Result<ExitCode> {
    let layout = Layout::current();
    let git = Git::from_env();
    match command {
        ProfileCommand::Init => {
            let report = profile::init(&layout, &git)?;
            let dir = layout.profile_dir();
            println!("created profile at {}", dir.display());
            if !report.moved.is_empty() {
                println!("moved into it: {}", report.moved.join(", "));
            }
            if report.wrote_starter {
                println!("wrote a starter config.toml");
            }
            println!(
                "next: `git -C {} remote add origin <url>`, then `h7 profile push`",
                dir.display()
            );
            server_running_hint();
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Status => {
            let status = profile::status(&layout, &git)?;
            print!("{}", status_text(&status, layout.home()));
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Clone { url } => {
            let report = profile::clone(&layout, &git, &url)?;
            println!("cloned {url} into {}", report.dir.display());
            if !report.looks_like_profile {
                println!(
                    "note: it holds no config.toml, plugins/, plugins.lock or registries.toml"
                );
            }
            for path in &report.ignored_legacy {
                println!("ignored while the profile is in use: {}", path.display());
            }
            println!(
                "next: `h7 plugin sync` installs what plugins.lock lists; \
                 each plugin asks for its permissions on this machine"
            );
            server_running_hint();
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Pull => {
            let report = profile::pull(&layout, &git)?;
            println!("profile up to date");
            if report.lock_changed {
                println!("plugins.lock changed: `h7 plugin sync` installs and removes to match");
            }
            println!("changed plugins take effect after `h7 plugin reload`");
            Ok(ExitCode::SUCCESS)
        }
        ProfileCommand::Push { message } => {
            let report = profile::push(&layout, &git, message.as_deref())?;
            println!(
                "{}",
                if report.committed {
                    "committed and pushed"
                } else {
                    "pushed (nothing new to commit)"
                }
            );
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// The server reads the shareable files' location once, at start.
pub fn server_running_hint() {
    let running = super::runtime()
        .ok()
        .is_some_and(|rt| rt.block_on(super::connect(false)).is_ok());
    if running {
        println!(
            "a server is running and still reads the old location; \
             `h7 server restart` switches it (open sessions end)"
        );
    }
}

pub fn status_text(status: &ProfileStatus, home: &Path) -> String {
    let mut text = String::new();
    if !status.in_use {
        text.push_str(&format!(
            "no profile: H7 reads config.toml and plugins/ from {}\n\
             `h7 profile init` makes one; `h7 profile clone <url>` fetches one\n",
            home.display()
        ));
        return text;
    }
    text.push_str(&format!("profile: {}\n", status.dir.display()));
    if status.repo {
        let mut parts = vec![format!(
            "branch {}",
            status.branch.as_deref().unwrap_or("(detached)")
        )];
        parts.push(match &status.remote {
            Some(url) => format!("remote {url}"),
            None => "no remote".to_owned(),
        });
        if let Some((ahead, behind)) = status.ahead_behind {
            parts.push(format!("{ahead} ahead, {behind} behind"));
        }
        text.push_str(&format!("git: {}\n", parts.join(", ")));
    } else {
        text.push_str("git: not a repository\n");
    }
    if !status.changes.is_empty() {
        text.push_str("changes:\n");
        for line in &status.changes {
            text.push_str(&format!("  {line}\n"));
        }
    }
    for path in &status.ignored_legacy {
        text.push_str(&format!(
            "ignored while the profile is in use: {}\n",
            path.display()
        ));
    }
    text
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use h7_profile::profile::ProfileStatus;

    use super::*;

    fn base() -> ProfileStatus {
        ProfileStatus {
            dir: PathBuf::from("/h/profile"),
            in_use: true,
            repo: true,
            branch: Some("main".into()),
            remote: Some("file:///r.git".into()),
            changes: vec![" M config.toml".into()],
            ahead_behind: Some((1, 0)),
            ignored_legacy: vec![PathBuf::from("/h/plugins")],
        }
    }

    #[test]
    fn status_text_names_location_git_state_and_ignored_files() {
        assert_eq!(
            status_text(&base(), std::path::Path::new("/h")),
            "profile: /h/profile\n\
             git: branch main, remote file:///r.git, 1 ahead, 0 behind\n\
             changes:\n   M config.toml\n\
             ignored while the profile is in use: /h/plugins\n"
        );
    }

    #[test]
    fn status_text_without_a_profile_says_how_to_make_one() {
        let s = ProfileStatus {
            in_use: false,
            repo: false,
            branch: None,
            remote: None,
            changes: vec![],
            ahead_behind: None,
            ignored_legacy: vec![],
            ..base()
        };
        assert_eq!(
            status_text(&s, std::path::Path::new("/h")),
            "no profile: H7 reads config.toml and plugins/ from /h\n\
             `h7 profile init` makes one; `h7 profile clone <url>` fetches one\n"
        );
    }
}
