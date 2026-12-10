use std::{
    env,
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail, ensure};
use clap::Command;
use clap_complete::{Shell, generate, generate_to};

pub(crate) fn run(command: &mut Command, install: bool) -> Result<()> {
    let configured = env::var_os("SHELL").context("Set SHELL to the current shell")?;
    let shell_name = Path::new(&configured)
        .file_stem()
        .and_then(|value| value.to_str())
        .context("Determine the current shell from SHELL")?;
    let shell: Shell = match shell_name {
        "pwsh" => Shell::PowerShell,
        name => name
            .parse()
            .map_err(|_| anyhow::anyhow!("Shell {name} is not supported"))?,
    };
    if !install {
        generate(shell, command, "hippo", &mut io::stdout());
        return Ok(());
    }

    let home = PathBuf::from(env::var_os("HOME").context("HOME is not set")?);
    let (directory, startup) = match shell {
        Shell::Bash => (
            home.join(".hippo/completions"),
            Some((
                home.join(".bashrc"),
                "source ~/.hippo/completions/hippo.bash",
            )),
        ),
        Shell::Zsh => (
            home.join(".zfunc"),
            Some((
                home.join(".zshrc"),
                "fpath+=(~/.zfunc); autoload -Uz compinit; compinit",
            )),
        ),
        Shell::Fish => {
            let config = env::var_os("XDG_CONFIG_HOME")
                .map(PathBuf::from)
                .filter(|path| path.is_absolute())
                .unwrap_or_else(|| home.join(".config"));
            (config.join("fish/completions"), None)
        }
        Shell::PowerShell => {
            let output = std::process::Command::new(&configured)
                .args(["-NoProfile", "-Command", "$PROFILE.CurrentUserCurrentHost"])
                .output()
                .context("Read the PowerShell profile path")?;
            ensure!(
                output.status.success(),
                "PowerShell did not report its profile path"
            );
            let path = String::from_utf8(output.stdout)?;
            let profile = PathBuf::from(path.trim());
            ensure!(
                profile.is_absolute(),
                "PowerShell profile must have an absolute path"
            );
            (
                home.join(".hippo/completions"),
                Some((profile, r#". "$HOME/.hippo/completions/_hippo.ps1""#)),
            )
        }
        _ => bail!(
            "Automatic completion installation is unsupported for {shell}. Use --show-completion to generate its script."
        ),
    };
    fs::create_dir_all(&directory)?;
    let installed = generate_to(shell, command, "hippo", directory)?;
    if let Some((file, line)) = startup {
        if let Some(directory) = file.parent() {
            fs::create_dir_all(directory)?;
        }
        let existing = match fs::read_to_string(&file) {
            Ok(content) => content,
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(error) => return Err(error.into()),
        };
        if !existing.lines().any(|current| current == line) {
            let mut startup = OpenOptions::new().create(true).append(true).open(&file)?;
            writeln!(startup, "\n{line}")?;
        }
    }
    println!("{shell} completion installed in {}", installed.display());
    Ok(())
}
