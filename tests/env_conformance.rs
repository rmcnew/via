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
