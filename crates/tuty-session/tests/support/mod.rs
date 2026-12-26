use std::{
    path::Path,
    time::{Duration, Instant},
};

pub struct Runtime(tempfile::TempDir);

impl Runtime {
    pub fn new() -> Self {
        Self(tempfile::tempdir_in("/tmp").unwrap())
    }

    pub fn path(&self) -> &Path {
        self.0.path()
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        let socket = self.path().join("control.sock");
        if !self.path().join("sessions").is_dir() {
            return;
        }
        let sessions = tuty_session::Session::discover(&socket, &[], &[]).unwrap_or_default();
        for session in &sessions {
            let _ = session.terminate();
        }
        let deadline = Instant::now() + Duration::from_secs(3);
        while sessions
            .iter()
            .any(|session| session.is_owned().unwrap_or(false))
            && Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

pub fn service(socket: &Path) -> tuty_workspace::Server {
    let mut service = tuty_workspace::Server::bind(socket).unwrap();
    service.set_session_executable(env!("CARGO_BIN_EXE_tuty-session").into());
    service
}
