//! Read subscription limits from the user's installed Codex app server.
use super::{Limit, LimitGroup, ReadError};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    env,
    ffi::{OsStr, OsString},
    io,
    path::PathBuf,
    process::Stdio,
    time::{Duration, UNIX_EPOCH},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader, Take},
    process::{Child, ChildStdin, ChildStdout, Command},
    sync::oneshot,
};

const DEADLINE: Duration = Duration::from_secs(10);
const RESPONSE_LIMIT: u64 = 4 * 1024 * 1024;

pub(super) fn read(mut reply: oneshot::Sender<Result<Vec<LimitGroup>, ReadError>>) {
    let result = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(runtime) => runtime.block_on(run(&mut reply, command(), DEADLINE)),
        Err(_) => Some(Err(ReadError::Unavailable)),
    };
    if let Some(result) = result {
        let _ = reply.send(result);
    }
}

fn command() -> Command {
    let mut paths: Vec<_> = env::split_paths(&env::var_os("PATH").unwrap_or_default())
        .filter(|path| path.is_absolute())
        .collect();
    if let Some(home) = env::var_os("HOME").map(PathBuf::from) {
        paths.extend([home.join(".local/bin"), home.join(".cargo/bin")]);
    }
    paths.extend([
        "/opt/homebrew/bin".into(),
        "/usr/local/bin".into(),
        "/usr/bin".into(),
    ]);
    let mut command = Command::new("codex");
    let path: OsString = env::join_paths(paths)
        .unwrap_or_else(|_| OsStr::new("/opt/homebrew/bin:/usr/local/bin:/usr/bin").into());
    command.env("PATH", path).current_dir(env::temp_dir());
    command.args(["app-server", "--listen", "stdio://"]);
    command
}

async fn run(
    reply: &mut oneshot::Sender<Result<Vec<LimitGroup>, ReadError>>,
    mut command: Command,
    deadline: Duration,
) -> Option<Result<Vec<LimitGroup>, ReadError>> {
    if reply.is_closed() {
        return None;
    }
    let mut child = match command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
    {
        Ok(child) => child,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Some(Err(ReadError::MissingCodex));
        }
        Err(_) => return Some(Err(ReadError::Unavailable)),
    };
    let result = tokio::select! {
        _ = reply.closed() => None,
        result = tokio::time::timeout(deadline, request(&mut child)) => {
            Some(result.unwrap_or(Err(ReadError::TimedOut)))
        }
    };
    // Always reap the child, including when a closed popover cancels a read.
    let _ = child.start_kill();
    let _ = child.wait().await;
    result
}

async fn request(child: &mut Child) -> Result<Vec<LimitGroup>, ReadError> {
    let mut input = child.stdin.take().ok_or(ReadError::Unavailable)?;
    let output = child.stdout.take().ok_or(ReadError::Unavailable)?;
    let mut output = BufReader::new(output.take(RESPONSE_LIMIT));
    exchange(
        &mut input,
        &mut output,
        1,
        "initialize",
        Some(json!({
            "clientInfo": {"name": "tuty", "title": "Tuty", "version": env!("CARGO_PKG_VERSION")}
        })),
    )
    .await?;
    send(&mut input, json!({"method": "initialized"})).await?;
    let account = exchange(
        &mut input,
        &mut output,
        2,
        "account/read",
        Some(json!({
            "refreshToken": false
        })),
    )
    .await?;
    match account.get("account") {
        Some(Value::Null) => return Err(ReadError::SignIn),
        Some(account) if account.get("type").and_then(Value::as_str) == Some("chatgpt") => {}
        Some(_) => return Err(ReadError::NoSubscription),
        None => return Err(ReadError::Unavailable),
    }
    let result = exchange(&mut input, &mut output, 3, "account/rateLimits/read", None).await?;
    let response: RateLimits =
        serde_json::from_value(result).map_err(|_| ReadError::Unavailable)?;
    Ok(response.groups())
}

async fn send(input: &mut ChildStdin, message: Value) -> Result<(), ReadError> {
    let mut bytes = serde_json::to_vec(&message).map_err(|_| ReadError::Unavailable)?;
    bytes.push(b'\n');
    input
        .write_all(&bytes)
        .await
        .map_err(|_| ReadError::Unavailable)
}

async fn exchange(
    input: &mut ChildStdin,
    output: &mut BufReader<Take<ChildStdout>>,
    id: u64,
    method: &str,
    params: Option<Value>,
) -> Result<Value, ReadError> {
    let mut message = json!({"id": id, "method": method});
    if let Some(params) = params {
        message["params"] = params;
    }
    send(input, message).await?;
    let mut line = Vec::new();
    loop {
        line.clear();
        let size = output
            .read_until(b'\n', &mut line)
            .await
            .map_err(|_| ReadError::Unavailable)?;
        if size == 0 || !line.ends_with(b"\n") {
            return Err(ReadError::Unavailable);
        }
        let mut message: Value =
            serde_json::from_slice(&line).map_err(|_| ReadError::Unavailable)?;
        if message.get("id").and_then(Value::as_u64) == Some(id) {
            return message
                .as_object_mut()
                .and_then(|message| message.remove("result"))
                .ok_or(ReadError::Unavailable);
        }
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RateLimits {
    rate_limits: Bucket,
    rate_limits_by_limit_id: Option<BTreeMap<String, Bucket>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Bucket {
    limit_name: Option<String>,
    primary: Option<Window>,
    secondary: Option<Window>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Window {
    used_percent: f64,
    window_duration_mins: Option<u64>,
    resets_at: Option<u64>,
}

impl RateLimits {
    fn groups(self) -> Vec<LimitGroup> {
        let mut buckets = self.rate_limits_by_limit_id.unwrap_or_default();
        if buckets.is_empty() {
            buckets.insert("codex".into(), self.rate_limits);
        }
        let main = buckets.remove_entry("codex");
        main.into_iter()
            .chain(buckets)
            .filter_map(|(id, bucket)| {
                let windows: Vec<_> =
                    [("Primary", bucket.primary), ("Secondary", bucket.secondary)]
                        .into_iter()
                        .filter_map(|(label, window)| {
                            window.map(|window| Limit {
                                label,
                                used_percent: window.used_percent.clamp(0., 100.),
                                duration_minutes: window.window_duration_mins,
                                resets_at: window.resets_at.and_then(|stamp| {
                                    UNIX_EPOCH.checked_add(Duration::from_secs(stamp))
                                }),
                            })
                        })
                        .collect();
                (!windows.is_empty()).then(|| LimitGroup {
                    is_main_quota: id == "codex",
                    name: bucket
                        .limit_name
                        .filter(|name| !name.trim().is_empty())
                        .unwrap_or_else(|| if id == "codex" { "Codex".into() } else { id }),
                    windows,
                })
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{fs, path::Path};

    fn fake_server(account: &str, limits: &str) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-ec",
            r#"
            read -r initialize
            case "$initialize" in *'"method":"initialize"'*) ;; *) exit 1 ;; esac
            printf '%s\n' '{"id":1,"result":{}}'
            read -r initialized
            test "$initialized" = '{"method":"initialized"}'
            read -r account
            test "$account" = '{"id":2,"method":"account/read","params":{"refreshToken":false}}'
            printf '{"id":2,"result":{"account":%s}}\n' "$1"
            read -r limits
            test "$limits" = '{"id":3,"method":"account/rateLimits/read"}'
            printf '%s\n' '{"method":"account/rateLimits/updated","params":{}}'
            printf '{"id":3,"result":%s}\n' "$2"
            "#,
            "fake-codex",
            account,
            &limits.lines().map(str::trim).collect::<String>(),
        ]);
        command
    }

    #[tokio::test]
    async fn reads_multiple_buckets_and_skips_missing_windows() {
        let (mut send, _receive) = oneshot::channel();
        let command = fake_server(
            r#"{"type":"chatgpt"}"#,
            r#"{"rateLimits":{},"rateLimitsByLimitId":{
                "alternate":{"limitName":"Alternate","secondary":{"usedPercent":17}},
                "codex":{"primary":{"usedPercent":100,"windowDurationMins":300,"resetsAt":1700000000}},
                "unavailable":{"primary":null}
            }}"#,
        );
        let groups = run(&mut send, command, DEADLINE).await.unwrap().unwrap();
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Codex");
        assert!(groups[0].is_main_quota);
        assert!(!groups[1].is_main_quota);
        let primary = &groups[0].windows[0];
        assert_eq!(primary.used_percent, 100.);
        assert_eq!(primary.duration_minutes, Some(300));
        assert_eq!(
            primary.resets_at,
            UNIX_EPOCH.checked_add(Duration::from_secs(1700000000))
        );
        assert_eq!(groups[1].name, "Alternate");
        assert_eq!(groups[1].windows[0].resets_at, None);
    }

    #[test]
    fn an_additional_bucket_stays_additional_when_the_codex_bucket_is_empty() {
        let response: RateLimits = serde_json::from_value(json!({
            "rateLimits": {},
            "rateLimitsByLimitId": {
                "codex": {},
                "image_gen": {"primary": {"usedPercent": 90}}
            }
        }))
        .unwrap();
        let groups = response.groups();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "image_gen");
        assert!(!groups[0].is_main_quota);
    }

    #[tokio::test]
    async fn reads_single_bucket_or_reports_missing_account() {
        let (mut send, _receive) = oneshot::channel();
        let command = fake_server(
            r#"{"type":"chatgpt"}"#,
            r#"{"rateLimits":{"secondary":{"usedPercent":5}}}"#,
        );
        let groups = run(&mut send, command, DEADLINE).await.unwrap().unwrap();
        assert_eq!(groups[0].windows[0].used_percent, 5.);
        let result = run(&mut send, fake_server("null", "{}"), DEADLINE).await;
        assert!(matches!(result, Some(Err(ReadError::SignIn))));
    }

    fn stalled_server(pid_file: &Path) -> Command {
        let mut command = Command::new("/bin/sh");
        command.args([
            "-c",
            r#"printf '%s' "$$" > "$1"; while read -r line; do :; done"#,
            "fake-codex",
        ]);
        command.arg(pid_file);
        command
    }

    async fn wait_for_pid(path: &Path) -> String {
        tokio::time::timeout(Duration::from_secs(3), async {
            loop {
                if let Ok(pid) = fs::read_to_string(path)
                    && !pid.is_empty()
                {
                    return pid;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }

    async fn assert_reaped(pid: &str) {
        let status = Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(Stdio::null())
            .status()
            .await
            .unwrap();
        assert!(!status.success());
    }

    #[tokio::test]
    async fn timeout_and_cancellation_reap_the_process() {
        let root = tempfile::tempdir().unwrap();
        let timeout_pid = root.path().join("timeout");
        let cancel_pid = root.path().join("cancel");
        let (mut timeout_sender, _timeout_receiver) = oneshot::channel();
        let (mut cancel_sender, cancel_receiver) = oneshot::channel();
        let (timed_out, cancelled, cancel_pid) = tokio::join!(
            run(
                &mut timeout_sender,
                stalled_server(&timeout_pid),
                Duration::from_secs(1)
            ),
            run(&mut cancel_sender, stalled_server(&cancel_pid), DEADLINE),
            async {
                let pid = wait_for_pid(&cancel_pid).await;
                drop(cancel_receiver);
                pid
            },
        );
        assert!(matches!(timed_out, Some(Err(ReadError::TimedOut))));
        assert!(cancelled.is_none());
        assert_reaped(&wait_for_pid(&timeout_pid).await).await;
        assert_reaped(&cancel_pid).await;
    }
}
