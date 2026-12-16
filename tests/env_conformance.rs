//! Runs the environment conformance suite against every environment implementation.

use std::error::Error;
use std::sync::Arc;

use bytes::Bytes;
use vied::env::{EnvHandle, EnvPath, LocalEnv};
use vied::testing::conformance::{self, FixtureWriter};
use vied::testing::{MemoryEnv, ScriptedProcess};

struct LocalFixtures;

impl FixtureWriter for LocalFixtures {
    fn write_file(&self, path: &EnvPath, data: &[u8]) -> Result<(), String> {
        let local = path.to_local();
        if let Some(parent) = local.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        std::fs::write(&local, data).map_err(|e| e.to_string())
    }
}

struct MemoryFixtures(MemoryEnv);

impl FixtureWriter for MemoryFixtures {
    fn write_file(&self, path: &EnvPath, data: &[u8]) -> Result<(), String> {
        self.0.add_file(path, data.to_vec());
        Ok(())
    }
}

#[tokio::test]
async fn the_local_environment_conforms() -> Result<(), Box<dyn Error>> {
    let tmp = tempfile::tempdir()?;
    let root = EnvPath::from_local(tmp.path())?;
    let env = EnvHandle::new(Arc::new(LocalEnv::new()));
    conformance::check_files(&env, &root, &LocalFixtures).await?;
    conformance::check_processes(&env).await?;
    Ok(())
}

#[tokio::test]
async fn the_memory_environment_conforms() -> Result<(), Box<dyn Error>> {
    let mem = MemoryEnv::new();
    let spec = conformance::conformance_process();
    mem.script_process(ScriptedProcess {
        program: spec.program().to_string_lossy().into_owned(),
        args: spec
            .arguments()
            .iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect(),
        stdout: Bytes::from_static(b"out"),
        stderr: Bytes::from_static(b"err"),
        code: 3,
        delay: std::time::Duration::ZERO,
    });
    let env = EnvHandle::new(Arc::new(mem.clone()));
    let root = EnvPath::new("/work")?;
    env.create_dir(&root).await?;
    conformance::check_files(&env, &root, &MemoryFixtures(mem)).await?;
    conformance::check_processes(&env).await?;
    Ok(())
}

#[tokio::test]
async fn local_reads_refuse_fifos_without_waiting_for_a_writer() -> Result<(), Box<dyn Error>> {
    // Finding M0-3.4: a FIFO (or a file swapped for one) was opened, and opening a FIFO for
    // reading waits until something writes to it.
    let tmp = tempfile::tempdir()?;
    let fifo = tmp.path().join("fifo");
    let made = std::process::Command::new("mkfifo").arg(&fifo).status()?;
    assert!(made.success(), "mkfifo failed");
    let env = EnvHandle::new(Arc::new(LocalEnv::new()));
    let path = EnvPath::from_local(&fifo)?;
    let result = tokio::time::timeout(std::time::Duration::from_secs(5), env.read_stream(&path))
        .await
        .map_err(|_| "reading a FIFO waited for a writer")?;
    assert_eq!(
        result.err().map(|e| e.kind()),
        Some(vied::env::EnvErrorKind::InvalidInput)
    );
    Ok(())
}

#[tokio::test]
async fn local_read_only_follows_the_users_write_access() -> Result<(), Box<dyn Error>> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let env = EnvHandle::new(Arc::new(LocalEnv::new()));
    let tmp = tempfile::tempdir()?;
    let mine = tmp.path().join("mine");
    std::fs::write(&mine, "x")?;
    let path = EnvPath::from_local(&mine)?;
    assert!(
        !env.stat(&path).await?.read_only,
        "the user's own 0644 file"
    );
    std::fs::set_permissions(&mine, std::fs::Permissions::from_mode(0o444))?;
    assert!(
        env.stat(&path).await?.read_only,
        "no write bits: read-only, even for root, as in Vim"
    );

    // Finding M0-1.6: read-only came from the permission bits alone, so a file that only its
    // owner may write looked writable to everyone. /etc/hosts is root's, with mode 0644.
    let hosts = std::path::Path::new("/etc/hosts");
    let meta = std::fs::metadata(hosts)?;
    assert_eq!(
        (meta.uid(), meta.mode() & 0o777),
        (0, 0o644),
        "this test expects /etc/hosts to be root's with mode 0644"
    );
    // A file vied creates belongs to the user vied runs as.
    let running_as_root = std::fs::metadata(&mine)?.uid() == 0;
    let stat = env.stat(&EnvPath::from_local(hosts)?).await?;
    assert_eq!(stat.read_only, !running_as_root);
    Ok(())
}
