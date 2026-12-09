//! Building the `hello` message.

use chalk_protocol::{Capabilities, EngineInfo, Hello, PROTOCOL_VERSION, ProjectReport};

/// Everything `hello` reports, gathered by the caller from the live state.
#[derive(Debug, Clone)]
pub struct HelloInputs {
    pub device_name: String,
    pub engines: Vec<EngineInfo>,
    pub projects: Vec<ProjectReport>,
    /// Display forms (`~/dev`) of the folders the person authorised for discovery.
    pub authorized_roots: Vec<String>,
    /// Task ids that are really running right now.
    pub running_tasks: Vec<String>,
    pub max_concurrent_tasks: u32,
}

/// Features this agent build supports, for the cloud's UI to key off.
pub const FEATURES: &[&str] = &["git", "watch"];

/// The `hello` for the current state. Sent again on every (re)connect, so the cloud's mirror of
/// this computer is rebuilt from facts rather than from what it last heard.
pub fn build_hello(inputs: HelloInputs) -> Hello {
    Hello {
        agent_version: crate::VERSION.to_string(),
        protocol: PROTOCOL_VERSION,
        device_name: inputs.device_name,
        capabilities: Capabilities {
            engines: inputs.engines,
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
            os: std::env::consts::OS.to_string(),
            arch: std::env::consts::ARCH.to_string(),
            max_concurrent_tasks: inputs.max_concurrent_tasks,
        },
        projects: inputs.projects,
        running_tasks: inputs.running_tasks,
        authorized_roots: inputs.authorized_roots,
    }
}

/// A name for this computer when the person did not choose one.
pub fn default_device_name() -> String {
    #[cfg(unix)]
    {
        let mut buf = [0u8; 256];
        // SAFETY: `gethostname` writes at most `buf.len()` bytes into the buffer we own.
        let rc = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
        if rc == 0 {
            let end = buf.iter().position(|b| *b == 0).unwrap_or(buf.len());
            let name = String::from_utf8_lossy(&buf[..end]).trim().trim_end_matches(".local").to_string();
            if !name.is_empty() {
                return name;
            }
        }
    }
    ["HOSTNAME", "COMPUTERNAME", "HOST"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
        .unwrap_or_else(|| "My computer".to_string())
}
