use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde_json::Value;
use std::{path::PathBuf, process::Stdio};
use tokio::{io::AsyncWriteExt, process::Command};

pub struct Request {
    pub prompt: String,
    pub images: Vec<Vec<u8>>,
    pub generate: bool,
}
pub trait Provider: Send + Sync {
    fn run(&self, req: Request) -> impl Future<Output = Result<String>> + Send;
}
pub struct Codex;
fn artwork(events: &[u8]) -> Result<String> {
    let thread = events
        .split(|c| *c == b'\n')
        .filter_map(|line| serde_json::from_slice::<Value>(line).ok())
        .find(|e| e["type"] == "thread.started")
        .context("missing thread")?;
    let id = uuid::Uuid::parse_str(thread["thread_id"].as_str().context("missing id")?)?;
    let home = std::env::var_os("CODEX_HOME")
        .map(PathBuf::from)
        .unwrap_or(std::env::home_dir().context("home")?.join(".codex"));
    let folder = home.join("generated_images").join(id.to_string());
    ensure!(!folder.is_symlink(), "invalid image folder");
    for f in std::fs::read_dir(folder)? {
        let f = f?;
        if f.file_type()?.is_file()
            && f.path().extension().is_some_and(|x| x == "png")
            && f.metadata()?.len() <= 16 * 1024 * 1024
        {
            let bytes = std::fs::read(f.path())?;
            ensure!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "invalid output");
            return Ok(STANDARD.encode(bytes));
        }
    }
    anyhow::bail!("missing png")
}
impl Provider for Codex {
    async fn run(&self, req: Request) -> Result<String> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("answer.txt");
        let mut cmd = Command::new("codex.exe");
        cmd.creation_flags(0x08000000)
            .kill_on_drop(true)
            .current_dir(dir.path())
            .args([
                "exec",
                "--ephemeral",
                "--ignore-user-config",
                "--ignore-rules",
                "--skip-git-repo-check",
                "--json",
                "-s",
                "read-only",
                "-c",
                "web_search=\"disabled\"",
                "-c",
                "project_doc_max_bytes=0",
                "-c",
                "shell_environment_policy.inherit=\"none\"",
            ])
            .arg("-o")
            .arg(&output)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        for feature in [
            "memories",
            "shell_tool",
            "shell_snapshot",
            "apps",
            "plugins",
            "multi_agent",
            "in_app_browser",
            "js_repl",
            "unified_exec",
        ] {
            cmd.args(["--disable", feature]);
        }
        if !req.generate {
            cmd.args(["--disable", "image_generation"]);
        }
        for (i, data) in req.images.iter().enumerate() {
            let path = dir.path().join(format!("ref{i}.png"));
            tokio::fs::write(&path, data).await?;
            cmd.arg("--image").arg(path);
        }
        let prompt = if req.generate {
            format!(
                "Use only image generation once. Return the PNG path. Illustration brief:\n{}",
                req.prompt
            )
        } else {
            req.prompt
        };
        let mut child = cmd.arg("-").spawn().context("Codex CLI unavailable")?;
        let mut stdin = child.stdin.take().context("stdin")?;
        let ((), result) = tokio::try_join!(
            async move {
                stdin.write_all(prompt.as_bytes()).await?;
                drop(stdin);
                Ok(())
            },
            child.wait_with_output()
        )?;
        ensure!(result.status.success(), "Codex failed");
        if req.generate {
            artwork(&result.stdout)
        } else {
            let answer = tokio::fs::read_to_string(output).await?;
            ensure!(
                !answer.trim().is_empty() && answer.len() <= 2 * 1024 * 1024,
                "invalid response"
            );
            Ok(answer)
        }
    }
}
