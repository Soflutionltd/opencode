//! Compatibility service for the standard desktop profile.
use super::{
    ConnectMode, ConnectedService, HttpBase, VersionPolicy, cli, registration_file,
    report_retry_notice, server_flags, service, shell_env, version_notice,
};
use std::sync::atomic::AtomicBool;

/// BackgroundService.ensure (packages/desktop/src/main/service/background-service.ts:52-156).
pub(super) fn ensure_service(
    mode: ConnectMode,
    policy: VersionPolicy,
    disposed: &AtomicBool,
) -> Result<ConnectedService, String> {
    let (reuse, isolated) = server_flags();
    let mut env = shell_env::service_env(isolated);
    let resolved = cli::resolve(&env, isolated)?;
    let file = registration_file(reuse, isolated, Some(&env))
        .ok_or_else(|| "Could not resolve service registration path".to_owned())?;
    if let Some(saved) = shell_env::saved_service_env(&file, &env)
        && !saved.is_empty()
    {
        let keys: Vec<&str> = saved.keys().map(String::as_str).collect();
        eprintln!(
            "opencode-rune: applying saved background service env keys: {}",
            keys.join(", ")
        );
        shell_env::apply_saved_service_env(&mut env, saved);
    }

    let bundled_version = if reuse || !resolved.bundled {
        None
    } else {
        resolved.version.clone()
    };
    let version = match policy {
        VersionPolicy::Standard => bundled_version
            .as_deref()
            .and_then(|v| cli::service_version(isolated, mode, v)),
        VersionPolicy::RequireBundled => {
            if reuse {
                None
            } else {
                let Some(v) = bundled_version.as_deref() else {
                    return Err(version_notice::ERR_NO_BUNDLED.to_owned());
                };
                Some(v.to_owned())
            }
        }
    };

    let mut command = resolved.command.clone();
    command.push("serve".into());
    command.push("--service".into());
    if isolated {
        // 0x0c0c = 3084 (background-service.ts:67): fixed port prevents two isolated servers
        // from booting against the same database.
        command.push("--hostname".into());
        command.push("0.0.0.0".into());
        command.push("--port".into());
        command.push(0x0c0c_u16.to_string());
    }

    let run = |req_version: Option<&str>| {
        service::ensure(
            &service::EnsureOptions {
                file: &file,
                version: req_version,
                command: &command,
                env: &env,
                timing: service::DEFAULT_TIMING,
                on_retry: &report_retry_notice,
            },
            disposed,
        )
    };

    let discovered = match run(version.as_deref()) {
        Ok(found) => found,
        Err(err)
            if resolved.bundled
                && cli::should_retry_ensure(version.as_deref(), &err)
                && resolved.version.is_some() =>
        {
            run(resolved.version.as_deref())?
        }
        Err(err) => return Err(err),
    };

    let password = discovered
        .endpoint
        .password
        .filter(|p| !p.is_empty())
        .ok_or_else(|| "V2 CLI background service did not provide authentication".to_owned())?;
    let origin = service::normalize_origin(&discovered.endpoint.url).ok_or_else(|| {
        format!(
            "Invalid background service URL: {}",
            discovered.endpoint.url
        )
    })?;

    let running_version = discovered
        .version
        .or_else(|| service::read_info(&file).and_then(|i| i.version));
    cli::spawn_clean_stages(
        mode,
        &resolved,
        running_version.as_deref(),
        discovered.pid,
        discovered.adopted_existing,
    );

    let adopted = running_version.map(|version| version_notice::AdoptedService {
        pid: Some(discovered.pid),
        version,
    });
    Ok(ConnectedService {
        http: HttpBase::new(origin).with_password(password),
        adopted,
        bundled_version,
    })
}
