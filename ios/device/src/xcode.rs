use crate::{Result, native::Settings};
use ios_protocol::DeviceError;
use plist::{Dictionary, Value};
use std::{
    fs,
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};

fn build_error() -> DeviceError {
    DeviceError::rejected("BUILD", "Runner build failed or test plan is invalid")
}

pub(crate) fn launch_error() -> DeviceError {
    DeviceError::rejected("LAUNCH", "Runner did not become ready")
}

fn only_item(list: &mut Value) -> Option<&mut Dictionary> {
    let [item] = list.as_array_mut()?.as_mut_slice() else {
        return None;
    };
    item.as_dictionary_mut()
}

fn test_target(plan: &mut Value) -> Option<&mut Dictionary> {
    let root = plan.as_dictionary_mut()?;
    let name = "AutomationRunnerUITests";
    if root.contains_key("TestConfigurations") {
        let config = only_item(root.get_mut("TestConfigurations")?)?;
        let target = only_item(config.get_mut("TestTargets")?)?;
        (target.get("BlueprintName")?.as_string()? == name).then_some(target)
    } else {
        if root
            .keys()
            .any(|key| key != name && key != "__xctestrun_metadata__")
        {
            return None;
        }
        root.get_mut(name)?.as_dictionary_mut()
    }
}

fn prepare_plan(products: &Path, settings: &Settings, token: &str) -> Result<PathBuf> {
    let mut plans = fs::read_dir(products)
        .map_err(|_| build_error())?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|ext| ext == "xctestrun"));
    let path = plans.next().ok_or_else(build_error)?;
    if plans.next().is_some() || path.is_symlink() {
        return Err(build_error());
    }
    let mut plan = Value::from_file(&path).map_err(|_| build_error())?;
    let target = test_target(&mut plan).ok_or_else(build_error)?;
    const ENV: &str = "EnvironmentVariables";
    if !target.contains_key(ENV) {
        target.insert(ENV.into(), Value::Dictionary(Dictionary::new()));
    }
    let vars = target
        .get_mut(ENV)
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(build_error)?;
    vars.insert("IOS_RUNNER_TOKEN".into(), token.into());
    vars.insert("IOS_RUNNER_PORT".into(), settings.port.to_string().into());
    vars.insert("IOS_OBSERVATION_MODE".into(), settings.mode.as_str().into());
    vars.insert("IOS_APP_BUNDLE".into(), settings.app.clone().into());
    // Keep __TESTROOT__ paths relative to the original products directory.
    let private = path.with_file_name("session.xctestrun");
    let file = crate::create_private(&private).map_err(|_| build_error())?;
    plan.to_writer_xml(file).map_err(|_| build_error())?;
    Ok(private)
}

fn command(program: &Path, run: &Path) -> Command {
    let mut cmd = Command::new(program);
    cmd.current_dir(run)
        .process_group(0)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .env_clear()
        .env("PATH", "/usr/bin:/bin:/usr/sbin:/sbin");
    for key in ["HOME", "USER", "LOGNAME", "DEVELOPER_DIR", "TMPDIR"] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    cmd
}

// Only a Child spawned here can be stopped. A persisted PID is never signalled.
pub(crate) struct Pending(Option<Child>);

impl Pending {
    fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.0.as_mut().unwrap().try_wait()
    }

    pub(crate) fn running(&mut self) -> Result<()> {
        match self.try_wait() {
            Ok(None) => Ok(()),
            _ => Err(launch_error()),
        }
    }

    pub(crate) fn pid(&self) -> u32 {
        self.0.as_ref().unwrap().id()
    }

    pub(crate) fn detach(mut self) {
        let mut child = self.0.take().unwrap();
        thread::spawn(move || {
            let _ = child.wait();
        });
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn build(command: &mut Command, timeout: Duration) -> Result<()> {
    let mut process = Pending(Some(command.spawn().map_err(|_| build_error())?));
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if let Some(status) = process.try_wait().map_err(|_| build_error())? {
            process.0.take();
            return status.success().then_some(()).ok_or_else(build_error);
        }
        thread::sleep(Duration::from_millis(100));
    }
    Err(build_error())
}

pub(crate) fn prepare(
    program: &Path,
    project: &Path,
    run: &Path,
    settings: &Settings,
    token: &str,
) -> Result<PathBuf> {
    let derived = run.join("DerivedData");
    let mut build_cmd = command(program, run);
    build_cmd
        .arg("build-for-testing")
        .arg("-project")
        .arg(project)
        .args([
            "-scheme",
            "AutomationRunner",
            "-destination",
            "generic/platform=iOS",
            "-derivedDataPath",
        ])
        .arg(&derived)
        .arg(format!("IOS_RUNNER_BUNDLE_ID={}", settings.bundle))
        .arg(format!("DEVELOPMENT_TEAM={}", settings.team));
    build(&mut build_cmd, Duration::from_secs(240))?;
    prepare_plan(&derived.join("Build/Products"), settings, token)
}

pub(crate) fn launch(
    program: &Path,
    run: &Path,
    plan: &Path,
    settings: &Settings,
) -> Result<Pending> {
    let derived = run.join("DerivedData");
    let child = command(program, run)
        .args(["test-without-building", "-xctestrun"])
        .arg(plan)
        .arg("-destination")
        .arg(format!("platform=iOS,id={}", settings.udid))
        .arg("-derivedDataPath")
        .arg(&derived)
        .args([
            "-parallel-testing-enabled",
            "NO",
            "-test-timeouts-enabled",
            "YES",
            "-default-test-execution-time-allowance",
            "3600",
            "-maximum-test-execution-time-allowance",
            "3600",
        ])
        .spawn()
        .map_err(|_| launch_error())?;
    Ok(Pending(Some(child)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn plan(targets: serde_json::Value) -> Value {
        let json = json!({"TestConfigurations":[{"TestTargets":targets}]});
        plist::to_value(&json).unwrap()
    }
    #[test]
    fn only_injects_into_the_expected_single_target() {
        let good = json!({"BlueprintName":"AutomationRunnerUITests"});
        assert!(test_target(&mut plan(json!([good]))).is_some());
        assert!(test_target(&mut plan(json!([good, good]))).is_none());
        assert!(test_target(&mut plan(json!([{"BlueprintName":"Other"}]))).is_none());
    }

    #[test]
    fn bounded_build_kills_only_its_child() {
        let mut fake = Command::new("/bin/sleep");
        fake.arg("10");
        let before = Instant::now();
        assert!(build(&mut fake, Duration::from_millis(20)).is_err());
        assert!(before.elapsed() < Duration::from_secs(3));
    }
}
