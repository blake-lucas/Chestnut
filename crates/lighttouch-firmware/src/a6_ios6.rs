//! Minimal 10B350 volumes: native kernel, shared OpenGLES/CoreAnimation, and the qualified activation candidate.
//! iOS 10's trust table, migration records and SideloadTools edits do not apply to this build.
use crate::activation;
use crate::codesign;
use crate::error::{Code, Error, Result};
use crate::fitcheck::{self, Firmware};
use crate::hfs::{Editor, Volume};
use crate::{files, keyboards::KeyboardCatalog, plistedit, sideload, system_edits};
use plist::{Dictionary, Value};
use std::collections::BTreeMap;
use std::io::Cursor;

const LOCKDOWND: &str = "usr/libexec/lockdownd";
const ORIGINAL_LOCKDOWND: &str = "74a854a2195794093af4e95f1a89eea37b6ad8a9a6047db4cf75c9e9504610eb";
const ACTIVATED_LOCKDOWND: &str = "9e3658ea0bf01fc1890343553d69b8c501c7d15c3acff7f596757ae8cb1994eb";
const UI_JOBS: [&str; 2] = ["com.apple.SpringBoard.plist", "com.apple.backboardd.plist"];

fn invalid(detail: &str) -> Error {
    crate::unsupported!("N42 iOS 6: {detail}")
}

fn metadata(fw: &Firmware) -> Result<Dictionary> {
    let cache = fw.cache().ok_or_else(|| invalid("missing armv7s shared cache"))?;
    let image =
        cache.image(&format!("/{}", sideload::XPCD_CACHE)).ok_or_else(|| invalid("missing launchd cache image"))?;
    let word = |at: usize| -> Result<usize> {
        Ok(u32::from_le_bytes(
            cache.data.get(at..at + 4).ok_or_else(|| invalid("truncated cache section"))?.try_into().unwrap(),
        ) as usize)
    };
    for (command, offset) in cache.load_commands(image) {
        if command != 1 {
            continue;
        }
        for index in 0..word(offset + 48)? {
            let section = offset + 56 + index * 68;
            if cache.data.get(section..section + 16).and_then(|b| b.split(|&c| c == 0).next())
                != Some(b"__xpcd_cache".as_slice())
            {
                continue;
            }
            let at =
                cache.file_offset(word(section + 32)? as u64).ok_or_else(|| invalid("unmapped launchd metadata"))?;
            let size = word(section + 36)?;
            let bytes = cache.data.get(at..at + size).ok_or_else(|| invalid("truncated launchd metadata"))?;
            let value =
                Value::from_reader(Cursor::new(bytes)).map_err(|e| invalid(&format!("launchd metadata: {e}")))?;
            let dict = value.into_dictionary().ok_or_else(|| invalid("launchd metadata is not a dictionary"))?;
            if dict.get("VersionNumber").and_then(Value::as_unsigned_integer) != Some(4) {
                return Err(invalid("expected launchd metadata v4"));
            }
            return Ok(dict);
        }
    }
    Err(invalid("missing launchd metadata section"))
}

fn prepare_jobs(metadata: &mut Dictionary) -> Result<Vec<(String, Dictionary)>> {
    let daemons = metadata
        .get_mut("LaunchDaemons")
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| invalid("missing LaunchDaemons"))?;
    let mut edited = Vec::new();
    for name in UI_JOBS {
        let path = format!("System/Library/LaunchDaemons/{name}");
        let job = daemons
            .get_mut(&format!("/{path}"))
            .and_then(Value::as_dictionary_mut)
            .ok_or_else(|| invalid("missing UI job"))?;
        let env = plistedit::dict(job, "EnvironmentVariables");
        env.remove("CA_ENABLE_OGL");
        for (key, value) in system_edits::SB_ENV_CA_OGL {
            env.insert(key.into(), value.into());
        }
        edited.push((path, job.clone()));
    }
    let agent = plistedit::dictionary([
        ("Label", "com.qemu.it-agent".into()),
        ("ProgramArguments", plistedit::strings(&["/usr/local/bin/it_agent"])),
        ("RunAtLoad", true.into()),
        ("KeepAlive", true.into()),
        ("StandardErrorPath", "/var/log/it_agent.log".into()),
    ]);
    daemons.insert(format!("/{}", sideload::AGENT_JOB), Value::Dictionary(agent.clone()));
    edited.push((sideload::AGENT_JOB.into(), agent));
    Ok(edited)
}

fn disable_bluetooth_job(metadata: &mut Dictionary) -> Result<(String, Dictionary)> {
    let path = system_edits::BT_JOB;
    let job = metadata
        .get_mut("LaunchDaemons")
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| invalid("missing LaunchDaemons"))?
        .get_mut(&format!("/{path}"))
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| invalid("missing BTServer job"))?;
    // The n42 engine has no Bluetooth HCI. Without Substrate BlueTool waits forever for HCI_Reset;
    // with Substrate its sandbox rejects the inserted dylib and launchd respawns it all session.
    job.insert("Disabled".into(), true.into());
    Ok((path.into(), job.clone()))
}

fn cache_current_job(ed: &Editor, metadata: &mut Dictionary, path: &str) -> Result<Dictionary> {
    let job = plistedit::read(ed, path)?.ok_or_else(|| invalid("invalid edited launchd job"))?;
    let key = format!("/{path}");
    let daemons = metadata
        .get_mut("LaunchDaemons")
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| invalid("missing LaunchDaemons"))?;
    if !daemons.contains_key(&key) {
        return Err(invalid("edited launchd job is absent from the native cache"));
    }
    daemons.insert(key, Value::Dictionary(job.clone()));
    Ok(job)
}

/// Keep native cached services intact while including jobs added by the shared bootstrap installer.
fn add_jailbreak_jobs(ed: &Editor, metadata: &mut Dictionary) -> Result<()> {
    let jobs = metadata
        .get_mut("LaunchDaemons")
        .and_then(Value::as_dictionary_mut)
        .ok_or_else(|| invalid("missing LaunchDaemons"))?;
    for directory in [crate::cydia::DAEMONS, "Library/LaunchDaemons"] {
        if !ed.exists(directory) {
            continue;
        }
        for name in ed.walk(directory)? {
            if !name.ends_with(".plist") {
                continue;
            }
            let path = format!("{directory}/{name}");
            let key = format!("/{path}");
            if !jobs.contains_key(&key) {
                let job = plistedit::read(ed, &path)?.ok_or_else(|| invalid("invalid added daemon job"))?;
                jobs.insert(key, Value::Dictionary(job));
            }
        }
    }
    Ok(())
}

fn cache_override(template: &[u8], metadata: &Dictionary) -> Result<Vec<u8>> {
    let mut bytes = template.to_vec();
    let section = codesign::sections(&bytes)
        .into_iter()
        .find(|s| s.name == "__xpcd_cache")
        .ok_or_else(|| invalid("launchd template has no metadata section"))?;
    let at = section.offset as usize;
    let payload = sideload::padded_metadata(metadata, section.size as usize)?;
    let target = bytes.get_mut(at..at + payload.len()).ok_or_else(|| invalid("truncated launchd template"))?;
    target.copy_from_slice(&payload);
    let signed = codesign::signed(&bytes, false)?;
    codesign::verified_code_directories(&signed)?;
    Ok(signed)
}

/// Build only the iOS 6 path qualified by the local restore/boot experiments.
pub fn volumes(
    i: &crate::a6_preparation::Inputs<'_>,
    fit: &fitcheck::Log,
    log: &dyn Fn(&str),
) -> Result<system_edits::Built> {
    if i.out.exists() {
        return Err(invalid("volume output already exists"));
    }
    std::fs::create_dir_all(i.out)?;
    let layout = crate::a6_storage::A6StorageLayout::standard();
    let system = i.out.join("system.img");
    let data = i.out.join("data.img");
    log("Extracting the iOS 6 system volume (shared GL CoreAnimation and AppSync)");
    crate::udif::extract_rootfs(&i.decrypted.join("rootfs.dmg"), &system)?;
    Editor::grow(&system, layout.system_bytes)?;
    let mut ed = Editor::open(&system)?;
    let version = plistedit::read(&ed, "System/Library/CoreServices/SystemVersion.plist")?
        .ok_or_else(|| invalid("missing system version"))?;
    if version.get("ProductVersion").and_then(Value::as_string) != Some("6.1.4")
        || version.get("ProductBuildVersion").and_then(Value::as_string) != Some("10B350")
    {
        return Err(invalid("system version must be 6.1.4 / 10B350"));
    }
    let original = ed.read(LOCKDOWND)?;
    if files::sha256(&original) != ORIGINAL_LOCKDOWND {
        return Err(invalid("unqualified lockdownd input"));
    }
    let (candidate, mut activated) =
        activation::run(&original, false).map_err(|e| Error::new(Code::ActivationFailed, e.0))?;
    if files::sha256(&candidate) != ACTIVATED_LOCKDOWND {
        return Err(invalid("activation output differs from the reviewed candidate"));
    }
    activated.data_ark = activation::data_ark_route(&original).and_then(|r| r.data_ark);
    let fw = Firmware::new(ed.snapshot()?, "armv7s", None);
    let agent = std::fs::read(i.helpers.join("it_agent"))?;
    codesign::verified_code_directories(&agent)?;
    fit.check(fitcheck::loads("it_agent", &agent, &fw, None), true, "not installed")?;
    let (engine, gl_owned) = system_edits::install_ca_ogl(&mut ed, i.helpers, &fw, fit, log)?;
    let front_end = std::fs::read(i.helpers.join(system_edits::helpers::OPENGLES))?;
    fit.check(
        fitcheck::environment(
            &fw,
            &[system_edits::SB_ENV_CA_OGL.iter().map(|(key, _)| key.to_string()).collect()],
            &[(system_edits::helpers::OPENGLES.into(), front_end)],
        ),
        false,
        "kept: a switch nothing reads is inert",
    )?;
    let gl_test = if i.gl_test {
        let bytes = std::fs::read(i.helpers.join(system_edits::helpers::GL_TEST.0))?;
        fit.check(fitcheck::loads("it_gltest", &bytes, &fw, None), true, "not installed")?;
        Some(bytes)
    } else {
        None
    };
    if i.appsync {
        fitcheck::check_app_sync(fit, &fw, i.helpers, system_edits::helpers::APPSYNC)?;
    } else {
        fit.not_installed("AppSync", "appsync off");
    }
    let mut jailbreak = None;
    if let Some(bootstrap) = i.jailbreak {
        let installed = crate::cydia::install_jailbreak(&mut ed, bootstrap, false)?;
        log(&installed.afc2);
        log(&installed.cydia);
        ed.write(system_edits::FSTAB, system_edits::FSTAB_RW.as_bytes().to_vec(), None)?;
        jailbreak = Some(installed);
    }
    let mut launchd = metadata(&fw)?;
    if jailbreak.is_some() {
        add_jailbreak_jobs(&ed, &mut launchd)?;
    }
    let mut jobs = prepare_jobs(&mut launchd)?;
    jobs.push(disable_bluetooth_job(&mut launchd)?);
    if i.gl_test {
        let path = format!("System/Library/LaunchDaemons/{}", system_edits::helpers::GL_TEST_JOB);
        let bytes = std::fs::read(i.helpers.join(system_edits::helpers::GL_TEST_JOB))?;
        let job = Value::from_reader(Cursor::new(bytes))
            .map_err(|e| invalid(&format!("GL fixture job: {e}")))?
            .into_dictionary()
            .ok_or_else(|| invalid("invalid GL fixture job"))?;
        launchd
            .get_mut("LaunchDaemons")
            .and_then(Value::as_dictionary_mut)
            .ok_or_else(|| invalid("missing LaunchDaemons"))?
            .insert(format!("/{path}"), Value::Dictionary(job.clone()));
        jobs.push((path, job));
    }
    if i.appsync {
        let cache = system_edits::dyld_cache("armv7s");
        let (_, name) =
            system_edits::install_app_sync(&mut ed, &i.helpers.join(system_edits::helpers::APPSYNC), &cache, log)?;
        let path = format!("System/Library/LaunchDaemons/{name}");
        let job = cache_current_job(&ed, &mut launchd, &path)?;
        jobs.push((path, job));
    }
    let standalone = cache_override(&std::fs::read(i.helpers.join("launchd-cache-template"))?, &launchd)?;
    fit.check(fitcheck::loads("launchd-cache-template", &standalone, &fw, None), true, "not installed")?;
    let keyboards = KeyboardCatalog::read(&ed);
    let formats = crate::setup::region_formats(&ed);
    let mut root_owned = vec![LOCKDOWND.to_string(), sideload::XPCD_CACHE.into(), sideload::AGENT.1.into()];
    root_owned.extend(gl_owned);
    if gl_test.is_some() {
        root_owned.push(system_edits::helpers::GL_TEST.1.into());
    }
    if i.appsync {
        root_owned.push(system_edits::APPSYNC_PATH.into());
    }
    ed.write(LOCKDOWND, candidate, None)?;
    for (path, job) in jobs {
        let mut bytes = Vec::new();
        Value::Dictionary(job).to_writer_xml(&mut bytes).map_err(|e| invalid(&format!("launchd job: {e}")))?;
        ed.write(&path, bytes, Some(0o644))?;
        root_owned.push(path);
    }
    ed.mkdirs("usr/local/bin")?;
    ed.write(sideload::AGENT.1, agent, Some(0o755))?;
    if let Some(bytes) = gl_test {
        ed.write(system_edits::helpers::GL_TEST.1, bytes, Some(system_edits::helpers::GL_TEST.2))?;
    }
    ed.mkdirs("System/Library/Caches/com.apple.xpcd")?;
    ed.write(sideload::XPCD_CACHE, standalone, Some(0o755))?;
    system_edits::set_override_switch(&mut ed, sideload::XPCD_CACHE)?;
    root_owned.extend(
        [
            "usr/local",
            "usr/local/bin",
            "System/Library/Caches/com.apple.xpcd",
            "System/Library/Caches/com.apple.dyld/enable-dylibs-to-override-cache",
        ]
        .map(String::from),
    );
    let modem = crate::baseband::install_mav5(&crate::ipsw::Ipsw::open(i.ipsw)?, "n42ap", &mut ed)?;
    log(&format!("Original modem firmware: {} files", modem.len()));
    root_owned.extend(modem);
    root_owned.extend(
        ["usr/local/standalone", "usr/local/standalone/firmware", "usr/local/standalone/firmware/Baseband"]
            .map(String::from),
    );
    ed.commit()?;
    let native = Volume::open(&system, true)?;
    native.set_owner(&root_owned.iter().map(String::as_str).collect::<Vec<_>>(), 0, 0, None, None)?;
    if let Some(installed) = &jailbreak {
        native.set_owner(&installed.root.iter().map(String::as_str).collect::<Vec<_>>(), 0, 0, None, None)?;
        native.set_owner(&installed.mobile.iter().map(String::as_str).collect::<Vec<_>>(), 501, 501, None, None)?;
        for (path, mode) in &installed.modes {
            native.set_owner(&[path.as_str()], 0, 0, Some(*mode), None)?;
        }
    }
    let owners = native.owners("private/var")?;
    drop(native);
    Editor::format(&data, layout.data_bytes, "Data", true, i.now)?;
    let mut seed = Editor::open(&data)?;
    system_edits::copy_tree(&Editor::open_read_only(&system)?, "private/var", &mut seed, "")?;
    let options = system_edits::Options {
        ca_ogl: false,
        web_proxy: false,
        skip_setup: true,
        firmware_arch: "armv7s".into(),
        language: i.language.clone(),
        keyboards: i.keyboards.clone(),
        setup_finished: i.setup_finished,
        ..Default::default()
    };
    system_edits::seed_data(
        &mut seed,
        "",
        &options,
        6,
        "6.1.4",
        activated.data_ark.as_deref(),
        keyboards.as_ref(),
        formats.as_ref(),
        i.now,
        log,
    )?;
    let paths = seed.walk("")?;
    seed.commit()?;
    let volume = Volume::open(&data, true)?;
    let mut by_owner: BTreeMap<(u32, u32), Vec<String>> = BTreeMap::new();
    for path in paths {
        let owner = owners.get(&path).copied().unwrap_or(if path == "mobile" || path.starts_with("mobile/") {
            (501, 501)
        } else {
            (0, 0)
        });
        by_owner.entry(owner).or_default().push(path);
    }
    for ((uid, gid), paths) in by_owner {
        volume.set_owner(&paths.iter().map(String::as_str).collect::<Vec<_>>(), uid, gid, None, None)?;
    }
    volume.set_content_protection()?;
    std::fs::write(
        i.out.join("activation.json"),
        serde_json::to_vec_pretty(&activated.record()).map_err(|e| invalid(&e.to_string()))?,
    )?;
    log("10B350 volumes built; stock kernel retained, shared OpenGLES installed, no iOS 10 migration or trust edits");
    Ok(system_edits::Built {
        system,
        data,
        activation: Some(activated),
        engine: Some(engine),
        guest_package: None,
        notes: Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bootstrap_jobs_join_cache_without_overwriting_native_jobs() {
        let path = std::env::temp_dir().join(format!("n42-jb-jobs-{}.hfs", std::process::id()));
        Editor::format(&path, 64 << 20, "Jobs", false, 1_700_000_000).unwrap();
        let mut ed = Editor::open(&path).unwrap();
        ed.mkdirs(crate::cydia::DAEMONS).unwrap();
        ed.mkdirs("Library/LaunchDaemons").unwrap();
        for name in ["native", "com.saurik.Cydia.Startup"] {
            let job = plistedit::dictionary([("Label", name.into()), ("RunAtLoad", true.into())]);
            let bytes = plistedit::serialize(&Value::Dictionary(job), plistedit::Format::Xml).unwrap();
            let directory = if name == "native" { crate::cydia::DAEMONS } else { "Library/LaunchDaemons" };
            ed.write(&format!("{directory}/{name}.plist"), bytes, Some(0o644)).unwrap();
        }
        let key = format!("/{}/native.plist", crate::cydia::DAEMONS);
        let native = Value::Dictionary(plistedit::dictionary([("KeepAlive", false.into())]));
        let mut jobs = Dictionary::new();
        jobs.insert(key.clone(), native.clone());
        let mut metadata = plistedit::dictionary([("LaunchDaemons", Value::Dictionary(jobs))]);
        add_jailbreak_jobs(&ed, &mut metadata).unwrap();
        let jobs = metadata["LaunchDaemons"].as_dictionary().unwrap();
        assert_eq!(jobs[&key], native);
        assert_eq!(jobs.len(), 2);
        assert_eq!(
            jobs["/Library/LaunchDaemons/com.saurik.Cydia.Startup.plist"].as_dictionary().unwrap()["Label"].as_string(),
            Some("com.saurik.Cydia.Startup")
        );
        drop(ed);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn bluetooth_job_is_disabled_in_the_native_cache() {
        let path = system_edits::BT_JOB;
        let original = plistedit::dictionary([("Label", "com.apple.BTServer".into()), ("KeepAlive", true.into())]);
        let mut cached = Dictionary::new();
        cached.insert(format!("/{path}"), Value::Dictionary(original));
        let mut metadata = plistedit::dictionary([("LaunchDaemons", Value::Dictionary(cached))]);
        let (edited_path, edited) = disable_bluetooth_job(&mut metadata).unwrap();
        assert_eq!(edited_path, path);
        assert_eq!(edited["Disabled"].as_boolean(), Some(true));
        assert_eq!(edited["KeepAlive"].as_boolean(), Some(true));
        assert_eq!(metadata["LaunchDaemons"].as_dictionary().unwrap()[&format!("/{path}")], Value::Dictionary(edited));
        assert!(disable_bluetooth_job(&mut Dictionary::new()).is_err());
    }

    #[test]
    fn appsync_job_updates_native_cache() {
        let dir = std::env::temp_dir().join(format!("n42-appsync-cache-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let image = dir.join("system.hfs");
        Editor::format(&image, 8 << 20, "System", false, 1_700_000_000).unwrap();
        let mut ed = Editor::open(&image).unwrap();
        ed.mkdirs(system_edits::DAEMONS).unwrap();
        ed.mkdirs("System/Library/Caches/com.apple.dyld").unwrap();
        ed.write(&system_edits::dyld_cache("armv7s"), Vec::new(), Some(0o644)).unwrap();
        let path = format!("{}/com.apple.mobile.installd.plist", system_edits::DAEMONS);
        let original = plistedit::dictionary([("Label", "com.apple.mobile.installd".into())]);
        let bytes = plistedit::serialize(&Value::Dictionary(original.clone()), plistedit::Format::Xml).unwrap();
        ed.write(&path, bytes, Some(0o644)).unwrap();
        let mut cached = Dictionary::new();
        cached.insert(format!("/{path}"), Value::Dictionary(original));
        let mut metadata = plistedit::dictionary([("LaunchDaemons", Value::Dictionary(cached))]);
        let helper = dir.join("libappsync.dylib");
        std::fs::write(&helper, b"AppSync").unwrap();
        system_edits::install_app_sync(&mut ed, &helper, &system_edits::dyld_cache("armv7s"), &|_| {}).unwrap();
        let edited = cache_current_job(&ed, &mut metadata, &path).unwrap();
        let inserted =
            edited["EnvironmentVariables"].as_dictionary().unwrap()["DYLD_INSERT_LIBRARIES"].as_string().unwrap();
        assert_eq!(inserted, format!("/{}", system_edits::APPSYNC_PATH));
        assert_eq!(metadata["LaunchDaemons"].as_dictionary().unwrap()[&format!("/{path}")], Value::Dictionary(edited));
        drop(ed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Optional pristine input: no volume writes, and no firmware is checked into the repository.
    #[test]
    fn qualified_helpers_and_candidate_fit_pristine_firmware() {
        let Some(system) = std::env::var_os("LIGHTTOUCH_TEST_IOS6_SYSTEM") else { return };
        let helpers = std::path::PathBuf::from(std::env::var_os("LT_GUEST_TOOLS").expect("LT_GUEST_TOOLS"));
        let fw = Firmware::new(Editor::open_read_only(std::path::Path::new(&system)).unwrap(), "armv7s", None);
        let mut after = metadata(&fw).unwrap();
        let before = after["LaunchDaemons"].as_dictionary().unwrap().clone();
        prepare_jobs(&mut after).unwrap();
        let jobs = after["LaunchDaemons"].as_dictionary().unwrap();
        assert_eq!(jobs.len(), before.len() + 1);
        for (path, job) in &before {
            if !UI_JOBS.iter().any(|name| path == &format!("/System/Library/LaunchDaemons/{name}")) {
                assert_eq!(&jobs[path], job, "unrelated job changed: {path}");
            }
        }
        let standalone =
            cache_override(&std::fs::read(helpers.join("launchd-cache-template")).unwrap(), &after).unwrap();
        let fit = fitcheck::loads("launchd-cache-template", &standalone, &fw, None);
        assert!(fit.fits, "{fit:?}");
        let agent = std::fs::read(helpers.join("it_agent")).unwrap();
        codesign::verified_code_directories(&agent).unwrap();
        let fit = fitcheck::loads("it_agent", &agent, &fw, None);
        assert!(fit.fits, "{fit:?}");
        let front_end = std::fs::read(helpers.join(system_edits::helpers::OPENGLES)).unwrap();
        let names = std::fs::read_to_string(helpers.join("gles-names.h")).unwrap();
        let fit = fitcheck::gles_front_end(&fw, &front_end, &names);
        assert!(fit.fits, "{fit:?}");
        fitcheck::check_app_sync(&fitcheck::Log::new(|_| {}), &fw, &helpers, system_edits::helpers::APPSYNC).unwrap();
        let original = fw.root.read(LOCKDOWND).unwrap();
        assert_eq!(files::sha256(&original), ORIGINAL_LOCKDOWND);
        let (candidate, _) = activation::run(&original, false).unwrap();
        assert_eq!(files::sha256(&candidate), ACTIVATED_LOCKDOWND);
    }

    #[test]
    fn job_update_preserves_unrelated_services() {
        let mut daemons = Dictionary::new();
        for name in UI_JOBS {
            daemons.insert(
                format!("/System/Library/LaunchDaemons/{name}"),
                Value::Dictionary(plistedit::dictionary([
                    ("Label", name.into()),
                    ("StandardOutPath", "/var/log/native-ui.log".into()),
                    ("EnvironmentVariables", Value::Dictionary(plistedit::dictionary([("CA_ENABLE_OGL", "0".into())]))),
                ])),
            );
        }
        let unrelated = Value::Dictionary(plistedit::dictionary([("KeepAlive", true.into())]));
        daemons.insert("/unrelated.plist".into(), unrelated.clone());
        let mut metadata =
            plistedit::dictionary([("VersionNumber", 4u64.into()), ("LaunchDaemons", Value::Dictionary(daemons))]);
        assert_eq!(prepare_jobs(&mut metadata).unwrap().len(), 3);
        let jobs = metadata["LaunchDaemons"].as_dictionary().unwrap();
        assert_eq!(jobs["/unrelated.plist"], unrelated);
        assert_eq!(jobs.len(), 4);
        for name in UI_JOBS {
            let job = jobs[&format!("/System/Library/LaunchDaemons/{name}")].as_dictionary().unwrap();
            let env = job["EnvironmentVariables"].as_dictionary().unwrap();
            assert!(env.get("CA_ENABLE_OGL").is_none());
            assert_eq!(env["MBX2D_PAGE_FLIP"].as_string(), Some("0"));
            assert_eq!(job["StandardOutPath"].as_string(), Some("/var/log/native-ui.log"));
            assert!(!job.contains_key("StandardErrorPath"));
        }
        assert!(prepare_jobs(&mut Dictionary::new()).is_err());
    }
}
