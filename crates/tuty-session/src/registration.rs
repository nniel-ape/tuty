//! OSC 7577 is a hint from a local TUI, never an executable command or a permission.
use base64::prelude::*;
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Binding {
    pub thread: Uuid,
    pid: u32,
    started: (u64, u64),
    shell: u32,
}

impl Binding {
    pub fn live(&self) -> bool {
        identity(self.pid, self.shell) == Some(self.started)
    }
}

#[cfg(target_os = "macos")]
pub(super) fn identity(pid: u32, shell: u32) -> Option<(u64, u64)> {
    use nix::libc::{PROC_PIDTBSDINFO, proc_bsdinfo, proc_pidinfo};
    use nix::unistd::{Pid, getsid};
    let process = Pid::from_raw(i32::try_from(pid).ok()?);
    if pid < 2 || getsid(Some(process)).ok()?.as_raw() != shell as i32 {
        return None;
    }
    let mut info = std::mem::MaybeUninit::<proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<proc_bsdinfo>() as i32;
    // SAFETY: libproc receives a correctly sized and aligned output buffer.
    if unsafe {
        proc_pidinfo(
            process.as_raw(),
            PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    } != size
    {
        return None;
    }
    // SAFETY: libproc initialized the full buffer.
    let info = unsafe { info.assume_init() };
    let name = info.pbi_comm.map(|b| b as u8);
    (info.pbi_pid == pid && info.pbi_pgid == info.e_tpgid && name.starts_with(b"codex"))
        .then_some((info.pbi_start_tvsec, info.pbi_start_tvusec))
}
#[cfg(not(target_os = "macos"))]
pub(super) fn identity(_: u32, _: u32) -> Option<(u64, u64)> {
    None
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}
fn verified(raw: &str, token: &str, now: u64) -> Option<(u32, u64, Option<Uuid>)> {
    if raw.len() + 8 > 2048 {
        return None;
    }
    let (body, mac) = raw.rsplit_once(":mac=")?;
    let digest = Sha256::new_with_prefix(body)
        .chain_update(b":")
        .chain_update(token)
        .finalize();
    if hex(&digest) != mac {
        return None;
    }
    let mut fields = body.split(':');
    let pid = fields.next()?.strip_prefix("pid=")?.parse().ok()?;
    let time = fields.next()?.strip_prefix("time=")?.parse().ok()?;
    if now.abs_diff(time) > 30 {
        return None;
    }
    let action = fields.next()?;
    if action == "clear=1" && fields.next().is_none() {
        return Some((pid, time, None));
    }
    let mut args = action.strip_prefix("argv=")?.split(',');
    let path = String::from_utf8(BASE64_STANDARD.decode(args.next()?).ok()?).ok()?;
    if !path.starts_with('/')
        || !path.ends_with("/codex")
        || BASE64_STANDARD.decode(args.next()?).ok()? != b"resume"
    {
        return None;
    }
    let id = BASE64_STANDARD.decode(args.next()?).ok()?;
    let thread = Uuid::parse_str(std::str::from_utf8(&id).ok()?).ok()?;
    if let Some(flag) = args.next()
        && BASE64_STANDARD.decode(flag).ok()? != b"--no-daemon"
    {
        return None;
    }
    if args.next().is_some()
        || fields.next().is_some_and(|s| !s.starts_with("cwd="))
        || fields.next().is_some()
    {
        return None;
    }
    Some((pid, time, Some(thread)))
}

pub(super) fn apply(binding: &mut Option<Binding>, raw: &str, token: &str, shell: u32) {
    let Ok(now) = SystemTime::now().duration_since(UNIX_EPOCH) else {
        return;
    };
    let Some((pid, time, thread)) = verified(raw, token, now.as_secs()) else {
        return;
    };
    let Some(started) = identity(pid, shell) else {
        return;
    };
    if started.0 > time {
        return;
    }
    if thread.is_some() || binding.is_some_and(|b| b.pid == pid) {
        *binding = thread.map(|thread| Binding {
            pid,
            thread,
            started,
            shell,
        });
    }
}

#[test]
fn signed_resume() {
    let id = Uuid::new_v4();
    let sign = |body: &str| {
        format!(
            "{body}:mac={}",
            hex(&Sha256::digest(format!("{body}:token")))
        )
    };
    let args = ["/bin/codex", "resume", &id.to_string(), "--no-daemon"]
        .map(|s| BASE64_STANDARD.encode(s))
        .join(",");
    let raw = sign(&format!("pid=10:time=100:argv={args}"));
    assert_eq!(verified(&raw, "token", 101), Some((10, 100, Some(id))));
    assert!(verified(&raw, "wrong", 101).is_none());
    assert!(verified(&raw, "token", 150).is_none());
    assert_eq!(
        verified(&sign("pid=10:time=100:clear=1"), "token", 100),
        Some((10, 100, None))
    );
    let invalid = args.replace(
        &BASE64_STANDARD.encode("resume"),
        &BASE64_STANDARD.encode("exec"),
    );
    assert!(
        verified(
            &sign(&format!("pid=10:time=100:argv={invalid}")),
            "token",
            100
        )
        .is_none()
    );
    assert!(identity(0, 0).is_none());
}
