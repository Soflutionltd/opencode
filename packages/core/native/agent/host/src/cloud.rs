//! Providers that want more than a key: a part of their address, or the sign-in of another program.
//! As the plugins of `packages/core/src/plugin/provider` do for them.
use super::{
    Shared,
    api::{Api, Vendor, Wire},
    chatgpt::now,
};
use opencode_ai::{
    Provider, Secret,
    auth::{AwsAuthMode, AwsCredentialSource, AwsCredentials, GoogleAdcAuth},
    provider::AuthSource,
    providers::{
        amazon_bedrock::AmazonBedrock, azure::Azure, cloudflare_ai_gateway::CloudflareAiGateway,
        google_vertex::GoogleVertex,
    },
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Stdio,
    sync::{Arc, LazyLock, Mutex, PoisonError},
    time::Duration,
};

type Fields = Map<String, Value>;

/// A part of an address that the user gives.
struct Blank {
    key: &'static str,
    title: &'static str,
    example: &'static str,
    /// Variables of the environment that hold it.
    names: &'static [&'static str],
    /// What stands for it when nobody gives it.
    usual: Option<&'static str>,
    /// What people copy with it.
    end: &'static str,
    /// Whether it is a whole address.
    whole: bool,
}

const BLANK: Blank = Blank {
    key: "",
    title: "",
    example: "",
    names: &[],
    usual: None,
    end: "",
    whole: false,
};

/// Another program the user signed in to.
#[derive(Clone, Copy, PartialEq)]
enum Program {
    Aws,
    Azure,
    Google,
}

pub struct Cloud {
    pub id: &'static str,
    /// What its key is called.
    label: &'static str,
    /// Variables of the environment that hold its key. The catalog mixes them with others.
    pub secrets: &'static [&'static str],
    blanks: &'static [Blank],
    program: Option<Program>,
}

const ACCOUNT: Blank = Blank {
    key: "accountId",
    title: "Cloudflare account ID",
    example: "e.g. 1234567890abcdef1234567890abcdef",
    names: &["CLOUDFLARE_ACCOUNT_ID"],
    ..BLANK
};
const PROJECT: Blank = Blank {
    key: "project",
    title: "Google Cloud project",
    example: "Project ID",
    names: &[
        "GOOGLE_VERTEX_PROJECT",
        "GOOGLE_CLOUD_PROJECT",
        "GCP_PROJECT",
        "GCLOUD_PROJECT",
    ],
    ..BLANK
};
const LOCATION: Blank = Blank {
    key: "location",
    title: "Location",
    example: "Location",
    names: &[
        "GOOGLE_VERTEX_LOCATION",
        "GOOGLE_CLOUD_LOCATION",
        "VERTEX_LOCATION",
    ],
    usual: Some("global"),
    ..BLANK
};
const REGION: Blank = Blank {
    key: "region",
    title: "AWS region",
    example: "e.g. eu-west-3",
    names: &["AWS_REGION", "AWS_DEFAULT_REGION"],
    usual: Some("us-east-1"),
    ..BLANK
};

static ALL: [Cloud; 9] = [
    Cloud {
        id: "azure",
        label: "API key",
        secrets: &["AZURE_API_KEY", "AZURE_COGNITIVE_SERVICES_API_KEY"],
        blanks: &[Blank {
            key: "resourceName",
            title: "Azure resource name",
            example: "e.g. my-models",
            names: &[
                "AZURE_RESOURCE_NAME",
                "AZURE_COGNITIVE_SERVICES_RESOURCE_NAME",
            ],
            end: ".openai.azure.com",
            ..BLANK
        }],
        program: Some(Program::Azure),
    },
    Cloud {
        id: "amazon-bedrock",
        label: "Bedrock API key",
        secrets: &["AWS_BEARER_TOKEN_BEDROCK"],
        blanks: &[REGION],
        program: Some(Program::Aws),
    },
    Cloud {
        id: "google-vertex",
        label: "API key (Gemini models only)",
        secrets: &["GOOGLE_VERTEX_API_KEY"],
        blanks: &[PROJECT, LOCATION],
        program: Some(Program::Google),
    },
    Cloud {
        id: "cloudflare-ai-gateway",
        label: "Gateway API token",
        secrets: &["CLOUDFLARE_API_TOKEN", "CF_AIG_TOKEN"],
        blanks: &[
            ACCOUNT,
            Blank {
                key: "gatewayId",
                title: "Cloudflare AI Gateway ID",
                example: "e.g. my-gateway",
                names: &["CLOUDFLARE_GATEWAY_ID"],
                ..BLANK
            },
        ],
        program: None,
    },
    Cloud {
        id: "cloudflare-workers-ai",
        label: "API key",
        secrets: &[
            "CLOUDFLARE_API_KEY",
            "CLOUDFLARE_WORKERS_AI_TOKEN",
            "CLOUDFLARE_API_TOKEN",
        ],
        blanks: &[ACCOUNT],
        program: None,
    },
    Cloud {
        id: "databricks",
        label: "Access token",
        secrets: &["DATABRICKS_TOKEN"],
        blanks: &[Blank {
            key: "host",
            title: "Databricks workspace",
            example: "e.g. my-workspace.cloud.databricks.com",
            names: &["DATABRICKS_HOST"],
            ..BLANK
        }],
        program: None,
    },
    Cloud {
        id: "infomaniak",
        label: "API key",
        secrets: &["INFOMANIAK_API_KEY"],
        blanks: &[Blank {
            key: "productId",
            title: "Infomaniak product ID",
            example: "e.g. 12345",
            names: &["INFOMANIAK_PRODUCT_ID"],
            ..BLANK
        }],
        program: None,
    },
    Cloud {
        id: "neon",
        label: "AI Gateway token",
        secrets: &["NEON_AI_GATEWAY_TOKEN"],
        blanks: &[Blank {
            key: "gatewayUrl",
            title: "Neon AI Gateway address",
            example: "https://…",
            names: &["NEON_AI_GATEWAY_BASE_URL"],
            whole: true,
            ..BLANK
        }],
        program: None,
    },
    Cloud {
        id: "snowflake-cortex",
        label: "Access token (PAT)",
        secrets: &["SNOWFLAKE_CORTEX_TOKEN", "SNOWFLAKE_CORTEX_PAT"],
        blanks: &[Blank {
            key: "account",
            title: "Snowflake account",
            example: "myorg-myaccount",
            names: &["SNOWFLAKE_ACCOUNT"],
            end: ".snowflakecomputing.com",
            ..BLANK
        }],
        program: None,
    },
];

pub fn find(provider: &str) -> Option<&'static Cloud> {
    ALL.iter().find(|own| own.id == provider)
}

fn variable(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .filter(|own| !own.trim().is_empty())
}

impl Blank {
    /// As an address takes it. None for what could lead the key somewhere else.
    fn tidy(&self, text: &str) -> Option<String> {
        let text = text.trim().trim_end_matches('/');
        if self.whole {
            let url = url::Url::parse(text).ok()?;
            let plain = url.scheme() == "https" && !text.contains(['?', '#', '@', '$']);
            return plain.then(|| text.into());
        }
        let start = ["https://", "http://"];
        let text = start
            .iter()
            .find_map(|own| text.strip_prefix(own))
            .unwrap_or(text);
        let text = text.strip_suffix(self.end).unwrap_or(text);
        let known = |own: char| own.is_ascii_alphanumeric() || matches!(own, '-' | '_' | '.');
        (!text.is_empty() && text.chars().all(known)).then(|| text.into())
    }

    /// The account says it first, then the configuration, then the environment.
    fn read(&self, account: Option<&Value>, settings: &Fields) -> Option<String> {
        let saved = account.and_then(|own| own["metadata"][self.key].as_str());
        let written = saved.or_else(|| settings.get(self.key)?.as_str());
        let written = written.filter(|own| !own.trim().is_empty());
        let written = written.map(str::to_owned);
        let given = written.or_else(|| self.names.iter().find_map(|name| variable(name)));
        match given {
            Some(own) => self.tidy(&own),
            None => self.usual.map(str::to_owned),
        }
    }
}

/// Whether a variable of an address is filled when a model is asked rather than before.
pub fn later(name: &str) -> bool {
    name == ENDPOINT || blank(name).is_some()
}

const ENDPOINT: &str = "GOOGLE_VERTEX_ENDPOINT";

fn blank(name: &str) -> Option<&'static Blank> {
    let mut all = ALL.iter().flat_map(|own| own.blanks);
    all.find(|own| own.names.first() == Some(&name) || own.names.contains(&name))
}

/// The address with what the user gave. The error is what is missing, for the user.
pub fn fill(base: &str, account: Option<&Value>, settings: &Fields) -> Result<String, String> {
    let mut parts = base.split("${");
    let mut full = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let (name, rest) = part.split_once('}').ok_or("Its address is not valid")?;
        let own = match blank(if name == ENDPOINT {
            "GOOGLE_VERTEX_LOCATION"
        } else {
            name
        }) {
            Some(own) => {
                let missing = || format!("Its {} is missing or not valid", own.title);
                let given = own.read(account, settings).ok_or_else(missing)?;
                if name == ENDPOINT {
                    near(&given)
                } else {
                    given
                }
            }
            None => variable(name).ok_or_else(|| format!("{name} is not set"))?,
        };
        full.push_str(&own);
        full.push_str(rest);
    }
    Ok(full)
}

/// The host of Vertex for a location.
fn near(location: &str) -> String {
    match location {
        "global" => "aiplatform.googleapis.com".into(),
        "eu" | "us" => format!("aiplatform.{location}.rep.googleapis.com"),
        own => format!("{own}-aiplatform.googleapis.com"),
    }
}

/// Where a Vertex key is taken, for the only models it opens.
const EXPRESS: &str = "https://aiplatform.googleapis.com/v1/publishers/google";

/// The complete address of a model, unless the account cannot reach it.
pub fn address(
    api: Api,
    base: &str,
    account: Option<&Value>,
    settings: &Fields,
) -> Result<String, String> {
    let key = match account {
        Some(own) => own["type"] == "key",
        None => find("google-vertex")
            .is_some_and(|own| own.secrets.iter().any(|name| variable(name).is_some())),
    };
    if api.vendor == Vendor::Vertex && key && base.contains("${") {
        return match api.wire {
            Wire::Gemini => Ok(EXPRESS.into()),
            _ => Err("An API key only opens Gemini models. Connect with Google Cloud".into()),
        };
    }
    fill(base, account, settings)
}

/// Settings that only say where and as whom to ask.
pub fn strip(settings: &mut Fields, provider: &str, api: Api) {
    let vendor = match api.vendor {
        Vendor::Azure => Some("azure"),
        Vendor::Bedrock => Some("amazon-bedrock"),
        Vendor::Vertex => Some("google-vertex"),
        Vendor::Gateway => Some("cloudflare-ai-gateway"),
        Vendor::Workers => Some("cloudflare-workers-ai"),
        _ => None,
    };
    for own in [vendor, Some(provider)].into_iter().flatten() {
        let Some(own) = find(own) else {
            continue;
        };
        for blank in own.blanks {
            settings.remove(blank.key);
        }
        let others: &[&str] = match own.program {
            Some(Program::Azure) => &["apiVersion", "useDeploymentBasedUrls"],
            Some(Program::Aws) => &[
                "profile",
                "endpoint",
                "bearerToken",
                "credentials",
                "accessKeyId",
                "secretAccessKey",
                "sessionToken",
            ],
            _ => &[],
        };
        for name in others {
            settings.remove(*name);
        }
    }
}

/// How a request says who asks, when it is not with a key.
pub enum Pass {
    /// Requests are signed.
    Aws(Box<AwsCredentials>),
    /// A token that goes in place of the key.
    Bearer(Secret),
    /// The library renews its token.
    Google,
}

/// Kept, since every new one asks Google for a token.
static GOOGLE: LazyLock<Arc<GoogleAdcAuth>> = LazyLock::new(|| Arc::new(GoogleAdcAuth::new()));

/// The connection of a provider that is not only reached with a key. None for the others.
pub fn provider(
    api: Api,
    base: &str,
    key: &Secret,
    pass: Option<&Pass>,
    settings: &Fields,
) -> Option<Provider> {
    match api.vendor {
        Vendor::Azure => {
            // The library adds the version to the addresses of Azure itself.
            let host = url::Url::parse(base).ok()?;
            let own = host
                .host_str()
                .is_some_and(|own| own.ends_with(".openai.azure.com"));
            let base = match base.strip_suffix("/v1") {
                Some(short) if own => short,
                _ => base,
            };
            let mut azure = Azure::from_base_url(base);
            if let Some(own) = settings.get("apiVersion").and_then(Value::as_str) {
                azure = azure.api_version(own);
            }
            if settings.get("useDeploymentBasedUrls") == Some(&json!(true)) {
                azure = azure.use_deployment_based_urls(true);
            }
            let azure = match pass {
                Some(Pass::Bearer(token)) => azure
                    .without_api_key()
                    .header("authorization", format!("Bearer {}", token.expose())),
                _ if key.expose().is_empty() => azure.without_api_key(),
                _ => azure.api_key(key.clone()),
            };
            Some(azure.build().ok()?.into_provider())
        }
        Vendor::Bedrock => {
            let bedrock = AmazonBedrock::builder().base_url(base);
            let bedrock = match pass {
                Some(Pass::Aws(own)) => bedrock
                    .region(own.region.clone())
                    .auth_mode(AwsAuthMode::SigV4)
                    .credentials((**own).clone()),
                _ if key.expose().is_empty() => bedrock.no_auth(),
                _ => bedrock.api_key(key.clone()),
            };
            Some(bedrock.build().ok()?.into_provider())
        }
        Vendor::Vertex => {
            let vertex = GoogleVertex::builder().base_url(base);
            let vertex = match pass {
                Some(Pass::Google) => vertex.auth(AuthSource::async_resolver(GOOGLE.clone())),
                _ if key.expose().is_empty() => vertex.auth(AuthSource::None),
                _ => vertex.api_key(key.clone()),
            };
            Some(vertex.build().into_provider())
        }
        Vendor::Gateway => {
            let gateway = match native(base) {
                Some((account, gateway)) => {
                    CloudflareAiGateway::account(account).gateway_id(gateway)
                }
                None => CloudflareAiGateway::from_base_url(base),
            };
            let gateway = gateway.build().into_provider();
            Some(if key.expose().is_empty() {
                gateway.no_auth()
            } else {
                gateway.api_key(key.clone())
            })
        }
        _ => None,
    }
}

/// The account and the gateway of an address where Cloudflare passes requests on as they are.
fn native(base: &str) -> Option<(&str, &str)> {
    let rest = base.strip_prefix("https://gateway.ai.cloudflare.com/v1/")?;
    let mut parts = rest.split('/');
    parts.next().zip(parts.next())
}

/// What a model is called there: a gateway takes away the name of who made it.
pub fn name(api: Api, base: &str, model: &str) -> String {
    if api.vendor != Vendor::Gateway {
        return model.into();
    }
    if let Some(own) = model.strip_prefix("workers-ai/") {
        return own.into();
    }
    if native(base).is_none() {
        return model.into();
    }
    match (
        model.strip_prefix("openai/"),
        model.strip_prefix("anthropic/"),
    ) {
        (Some(own), _) => own.into(),
        (_, Some(own)) => own.replace('.', "-"),
        _ => model.into(),
    }
}

/// The gateway requests go through, where the address does not say it.
pub fn gateway(
    api: Api,
    base: &str,
    account: Option<&Value>,
    settings: &Fields,
) -> Option<(&'static str, String)> {
    if api.vendor != Vendor::Gateway || native(base).is_some() {
        return None;
    }
    let own = blank("CLOUDFLARE_GATEWAY_ID")?;
    Some(("cf-aig-gateway-id", own.read(account, settings)?))
}

fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// A program of the user: the one of the terminal, else where its installers put it.
fn tool(name: &str) -> Option<PathBuf> {
    let places = std::env::var_os("PATH").unwrap_or_default();
    let mut places = std::env::split_paths(&places).collect::<Vec<_>>();
    places.extend(home().map(|home| home.join(".local/bin")));
    places.extend(["/opt/homebrew/bin", "/usr/local/bin"].map(PathBuf::from));
    let files = places.into_iter().filter(|place| place.is_absolute());
    files
        .map(|place| place.join(name))
        .find(|file| rustix::fs::access(file, rustix::fs::Access::EXEC_OK).is_ok())
}

/// What a program answers. Its errors can name an account, so only the first line is kept.
async fn run(name: &str, arguments: &[&str]) -> Result<Value, String> {
    let file = tool(name).ok_or_else(|| format!("The `{name}` command is not installed"))?;
    let work = tokio::process::Command::new(file)
        .args(arguments)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let done = tokio::time::timeout(Duration::from_secs(20), work).await;
    let done = done.map_err(|_| format!("The `{name}` command did not answer"))?;
    let done = done.map_err(|_| format!("The `{name}` command could not start"))?;
    if !done.status.success() {
        let text = String::from_utf8_lossy(&done.stderr);
        let mut lines = text.lines().map(str::trim);
        let line = lines.find(|own| !own.is_empty()).unwrap_or("it failed");
        let line = line.chars().take(300).collect::<String>();
        return Err(format!("The `{name}` command says: {line}"));
    }
    serde_json::from_slice(&done.stdout)
        .map_err(|_| format!("The `{name}` command gave an answer that cannot be read"))
}

/// Used a little less long than it lasts.
const MARGIN: i64 = 5 * 60 * 1000;

/// What other programs gave, until it ends.
static KEPT: LazyLock<Mutex<HashMap<String, (Kept, i64)>>> = LazyLock::new(Mutex::default);

#[derive(Clone)]
enum Kept {
    Token(Secret),
    Keys(AwsCredentials),
}

fn kept(name: &str) -> Option<Kept> {
    let all = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    let (own, end) = all.get(name)?;
    (end - now() > MARGIN).then(|| own.clone())
}

fn keep(name: String, own: Kept, end: i64) {
    let mut all = KEPT.lock().unwrap_or_else(PoisonError::into_inner);
    all.insert(name, (own, end));
}

fn moment(text: &str) -> Option<i64> {
    let own = chrono::DateTime::parse_from_rfc3339(text).ok()?;
    Some(own.timestamp_millis())
}

/// The token of the user for an address of Azure, which wants another one for Foundry.
async fn azure(base: &str) -> Result<Secret, String> {
    let url = url::Url::parse(base).map_err(|_| "Its address is not valid")?;
    let foundry = url
        .host_str()
        .is_some_and(|own| own.ends_with(".services.ai.azure.com"));
    let scope = if foundry && !url.path().starts_with("/models") {
        "https://ai.azure.com/.default"
    } else {
        "https://cognitiveservices.azure.com/.default"
    };
    if let Some(Kept::Token(own)) = kept(scope) {
        return Ok(own);
    }
    let asked = ["account", "get-access-token", "--scope", scope];
    let own = run("az", &[&asked[..], &["--output", "json"]].concat()).await?;
    let token = own["accessToken"].as_str().filter(|own| !own.is_empty());
    let token = Secret::new(token.ok_or("The `az` command gave no token")?);
    // Older versions only give the time of this computer.
    let end = own["expires_on"].as_i64().map(|own| own * 1000);
    let end = end.unwrap_or_else(|| now() + 2 * MARGIN);
    keep(scope.into(), Kept::Token(token.clone()), end);
    Ok(token)
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Exported {
    access_key_id: String,
    secret_access_key: String,
    session_token: Option<String>,
    expiration: Option<String>,
}

/// The keys of an AWS profile. Those that sign in elsewhere first are asked to the `aws` command.
async fn aws(profile: Option<&str>, region: &str) -> Result<AwsCredentials, String> {
    let plain = AwsCredentialSource::DefaultChain {
        region: region.into(),
        profile: profile.map(str::to_owned),
    };
    if let Ok(own) = plain.resolve(region) {
        return Ok(own);
    }
    let name = format!("aws {}", profile.unwrap_or_default());
    if let Some(Kept::Keys(mut own)) = kept(&name) {
        own.region = region.into();
        return Ok(own);
    }
    let mut asked = vec!["configure", "export-credentials", "--format", "process"];
    if let Some(profile) = profile {
        asked.extend(["--profile", profile]);
    }
    let own = Exported::deserialize(run("aws", &asked).await?)
        .map_err(|_| "The `aws` command gave no credentials")?;
    let mut keys = AwsCredentials::new(region, own.access_key_id, own.secret_access_key);
    if let Some(token) = own.session_token {
        keys = keys.session_token(token);
    }
    let end = own.expiration.as_deref().and_then(moment);
    keep(
        name,
        Kept::Keys(keys.clone()),
        end.unwrap_or_else(|| now() + 2 * MARGIN),
    );
    Ok(keys)
}

/// Keys written in a configuration.
fn written(settings: &Fields, region: &str) -> Option<AwsCredentials> {
    let own = match settings.get("credentials") {
        Some(Value::Object(own)) => own,
        _ => settings,
    };
    let text = |name: &str| own.get(name)?.as_str().filter(|own| !own.is_empty());
    let keys = AwsCredentials::new(region, text("accessKeyId")?, text("secretAccessKey")?);
    Some(match text("sessionToken") {
        Some(token) => keys.session_token(token),
        None => keys,
    })
}

/// Variables that lead to the keys of an AWS account.
const CHAIN: [&str; 5] = [
    "AWS_PROFILE",
    "AWS_ACCESS_KEY_ID",
    "AWS_WEB_IDENTITY_TOKEN_FILE",
    "AWS_CONTAINER_CREDENTIALS_RELATIVE_URI",
    "AWS_CONTAINER_CREDENTIALS_FULL_URI",
];

impl Cloud {
    /// Whether it can be used without an account, thanks to what this computer is set up for.
    pub fn ambient(&self) -> bool {
        match self.program {
            Some(Program::Aws) => CHAIN.iter().any(|name| variable(name).is_some()),
            Some(Program::Google) => {
                PROJECT.read(None, &Fields::new()).is_some() && google().is_some()
            }
            _ => false,
        }
    }

    /// Whether the configuration of the user is enough.
    pub fn configured(&self, settings: &Fields) -> bool {
        match self.program {
            Some(Program::Aws) => {
                written(settings, "").is_some() || settings.contains_key("profile")
            }
            Some(Program::Google) => settings.contains_key("project") && google().is_some(),
            _ => false,
        }
    }

    /// Asks with the account of a program.
    pub async fn pass(
        &self,
        base: &str,
        account: Option<&Value>,
        settings: &Fields,
    ) -> Result<Option<Pass>, String> {
        Ok(match self.program {
            Some(Program::Aws) => {
                let region = REGION.read(account, settings);
                let region = region.ok_or("Its AWS region is not valid")?;
                if account.is_none()
                    && let Some(own) = written(settings, &region)
                {
                    return Ok(Some(Pass::Aws(Box::new(own))));
                }
                let saved = account.and_then(|own| own["metadata"]["profile"].as_str());
                let profile = saved.or_else(|| settings.get("profile")?.as_str());
                Some(Pass::Aws(Box::new(aws(profile, &region).await?)))
            }
            Some(Program::Azure) => Some(Pass::Bearer(azure(base).await?)),
            Some(Program::Google) => Some(Pass::Google),
            None => None,
        })
    }

    /// Whether an account uses the program of this provider.
    pub fn uses(&self, account: &Value) -> bool {
        let method = self.program.map(Program::method);
        account["type"] == "external" && account["methodID"].as_str() == method
    }

    /// How it can be connected.
    pub fn methods(&self, settings: &Fields) -> Vec<Value> {
        let mut key = json!({"type":"key","label":self.label});
        let form = self.asked(settings);
        // A Vertex key needs neither a project nor a location.
        if !form.is_empty() && self.program != Some(Program::Google) {
            key["form"] = form.clone().into();
        }
        let mut all = vec![key];
        let Some(program) = self.program else {
            return all;
        };
        let form = match program {
            Program::Azure if tool("az").is_some() => form,
            Program::Aws => {
                let profiles = profiles();
                if profiles.is_empty() {
                    return all;
                }
                let mut fields = vec![choice(
                    json!({"key":"profile","title":"AWS profile","placeholder":"Profile name"}),
                    &profiles,
                    None,
                )];
                fields.extend(form);
                fields
            }
            Program::Google => {
                let Some(gcloud) = gcloud().filter(|own| own.is_dir() || google().is_some()) else {
                    return all;
                };
                let (projects, mut locations) = near_google(&gcloud);
                let mut project =
                    json!({"key":"project","title":PROJECT.title,"placeholder":PROJECT.example});
                if google().is_none() {
                    let text = "Run `gcloud auth application-default login` in a terminal first.";
                    project["description"] = json!(text);
                }
                let first = PROJECT.read(None, settings);
                let first = first.or_else(|| projects.first().cloned());
                let place = LOCATION.read(None, settings);
                locations.splice(0..0, ["global", "us", "eu"].map(str::to_owned));
                let text =
                    "global has the most models. Choose us, eu or a region to keep data there.";
                vec![
                    choice(project, &projects, first),
                    choice(
                        json!({"key":"location","title":LOCATION.title,"placeholder":LOCATION.example,"description":text}),
                        &locations,
                        place,
                    ),
                ]
            }
            Program::Azure => return all,
        };
        let mut own = json!({"type":"external","id":program.method(),"label":program.label()});
        if !form.is_empty() {
            own["form"] = form.into();
        }
        all.push(own);
        all
    }

    /// The parts of its address that nothing else gives.
    fn asked(&self, settings: &Fields) -> Vec<Value> {
        if settings.get("baseURL").is_some_and(Value::is_string) {
            return vec![];
        }
        let open = self.blanks.iter().filter(|own| {
            let given = own.names.iter().any(|name| variable(name).is_some());
            !given && !settings.contains_key(own.key)
        });
        open.map(|own| {
            let mut field = json!({"type":"string","key":own.key,"title":own.title,
                "placeholder":own.example,"required":true});
            if let Some(usual) = own.usual {
                field["default"] = json!(usual);
            }
            field
        })
        .collect()
    }

    /// What an account keeps of the answers to its form. The error is for the user.
    pub fn answered(
        &self,
        answer: &Fields,
        settings: &Fields,
        external: bool,
    ) -> Result<Value, String> {
        let mut kept = Fields::new();
        let google = self.program == Some(Program::Google);
        for own in self.blanks {
            let given = answer.get(own.key).and_then(Value::as_str);
            let given = given.map(str::trim).filter(|own| !own.is_empty());
            if let Some(given) = given {
                let given = own
                    .tidy(given)
                    .ok_or_else(|| format!("{} is not valid", own.title))?;
                kept.insert(own.key.into(), given.into());
            } else if (external || !google)
                && settings.get("baseURL").is_none()
                && own.read(None, settings).is_none()
            {
                return Err(format!("{} is required", own.title));
            }
        }
        if external && self.program == Some(Program::Aws) {
            let own = answer.get("profile").and_then(Value::as_str);
            let own = own.map(str::trim).filter(|own| !own.is_empty());
            let own = own.ok_or("AWS profile is required")?;
            // It is given to a command.
            if own.starts_with('-') || own.chars().any(char::is_control) {
                return Err("AWS profile is not valid".into());
            }
            kept.insert("profile".into(), own.into());
        }
        let known = |name: &String| kept.contains_key(name);
        if let Some(name) = answer.keys().find(|name| !known(name)) {
            let empty = answer[name]
                .as_str()
                .is_some_and(|own| own.trim().is_empty());
            if !empty {
                return Err(format!("Unknown answer: {name}"));
            }
        }
        Ok(kept.into())
    }

    /// The method of its program.
    pub fn method(&self) -> Option<&'static str> {
        self.program.map(Program::method)
    }
}

impl Program {
    fn method(self) -> &'static str {
        match self {
            Self::Aws => "aws-profile",
            Self::Azure => "azure-cli",
            Self::Google => "google-adc",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Aws => "AWS profile (SSO or named profile)",
            Self::Azure => "Microsoft Entra ID (Azure CLI)",
            Self::Google => "Google Cloud credentials (gcloud auth or environment)",
        }
    }
}

/// A question with answers to pick from, or another one.
fn choice(mut field: Value, known: &[String], first: Option<String>) -> Value {
    let mut seen = BTreeSet::new();
    let known = known.iter().filter(|own| seen.insert(own.as_str()));
    let known = known.map(|own| json!({"value":own,"label":own}));
    field["options"] = known.collect::<Vec<_>>().into();
    field["type"] = json!("string");
    field["required"] = json!(true);
    field["custom"] = json!(true);
    if let Some(first) = first {
        field["default"] = json!(first);
    }
    field
}

/// The profiles in the files of AWS. Only their names are read.
fn profiles() -> Vec<String> {
    let place = |name: &str, usual: &str| {
        let own = variable(name).map(PathBuf::from);
        own.or_else(|| Some(home()?.join(".aws").join(usual)))
    };
    let mut found = BTreeSet::new();
    for (file, config) in [
        (place("AWS_CONFIG_FILE", "config"), true),
        (place("AWS_SHARED_CREDENTIALS_FILE", "credentials"), false),
    ] {
        let text = file.and_then(|file| std::fs::read_to_string(file).ok());
        for line in text.unwrap_or_default().lines() {
            let line = line.trim().strip_prefix('[');
            let Some(own) = line.and_then(|own| own.split(']').next()) else {
                continue;
            };
            let own = own.trim();
            let own = match own.strip_prefix("profile ") {
                Some(own) if config => own.trim(),
                None if !config || own == "default" => own,
                _ => continue,
            };
            if !own.is_empty() {
                found.insert(own.to_owned());
            }
        }
    }
    found.into_iter().collect()
}

/// The folder of the `gcloud` command.
fn gcloud() -> Option<PathBuf> {
    let usual = || Some(home()?.join(".config/gcloud"));
    match variable("CLOUDSDK_CONFIG") {
        Some(own) => match own.strip_prefix('~') {
            Some(rest) => Some(home()?.join(rest.trim_start_matches('/'))),
            None => Some(own.into()),
        },
        None => usual(),
    }
}

/// The file Google's own programs sign in with.
fn google() -> Option<PathBuf> {
    let own = variable("GOOGLE_APPLICATION_CREDENTIALS").map(PathBuf::from);
    let own = own.or_else(|| Some(gcloud()?.join("application_default_credentials.json")));
    own.filter(|own| own.is_file())
}

/// The projects and regions `gcloud` is set up for, the one in use first.
fn near_google(folder: &Path) -> (Vec<String>, Vec<String>) {
    let read = |file: PathBuf| std::fs::read_to_string(file).ok();
    let used = read(folder.join("active_config")).unwrap_or_default();
    let used = match used.trim() {
        "" => "config_default".to_owned(),
        own => format!("config_{own}"),
    };
    let files = std::fs::read_dir(folder.join("configurations"));
    let files = files.into_iter().flatten().flatten();
    let files = files.map(|own| own.path());
    let mut files = files.collect::<Vec<_>>();
    files.sort_by_key(|own| {
        let name = own.file_name().unwrap_or_default().to_owned();
        (name.to_str() != Some(used.as_str()), name)
    });
    let (mut projects, mut regions) = (vec![], vec![]);
    for text in files.into_iter().filter_map(read) {
        for line in text.lines() {
            let Some((name, own)) = line.split_once('=') else {
                continue;
            };
            let own = own.trim().to_owned();
            match name.trim() {
                "project" if !own.is_empty() => projects.push(own),
                "region" if !own.is_empty() => regions.push(own),
                _ => {}
            }
        }
    }
    let file = google().and_then(read);
    let file = file.and_then(|own| serde_json::from_str::<Value>(&own).ok());
    let quota = file.and_then(|own| own["quota_project_id"].as_str().map(str::to_owned));
    projects.extend(quota);
    (projects, regions)
}

/// A model the user made available in Azure, under the name they gave it.
#[derive(Clone, PartialEq, Debug)]
pub struct Deployment {
    pub name: String,
    pub model: String,
}

/// How often Azure is asked what it has.
const EVERY: Duration = Duration::from_secs(10 * 60);

/// Keeps the models of the Azure account current until the service stops. All those of the catalog
/// stand in until it answers.
pub async fn follow(host: Shared) {
    let mut before = None;
    loop {
        let (account, found) = deployments(&host).await;
        // A passing failure changes nothing for the same account.
        if found.is_some() || account != before {
            let known = &host.models.deployed;
            let mut known = known.write().unwrap_or_else(PoisonError::into_inner);
            if *known != found {
                *known = found;
                drop(known);
                host.listed();
            }
        }
        before = account;
        tokio::select! {
            () = tokio::time::sleep(EVERY) => {}
            () = host.accounts.azure.notified() => {}
        }
    }
}

/// The account in use, and what it has when Azure says it.
async fn deployments(host: &Shared) -> (Option<String>, Option<Vec<Deployment>>) {
    let Ok(saved) = super::connect::saved(host).await else {
        return (None, None);
    };
    let own = saved.into_iter().rfind(|own| own.integration == "azure");
    let id = own.as_ref().map(|own| own.id.clone());
    (id, listed(host, own.map(|own| own.value)).await)
}

async fn listed(host: &Shared, account: Option<Value>) -> Option<Vec<Deployment>> {
    let own = find("azure")?;
    let settings = host.settings("azure");
    // Another address can have other models.
    if settings.contains_key("baseURL") {
        return None;
    }
    let base = fill(
        "https://${AZURE_RESOURCE_NAME}.openai.azure.com/openai",
        account.as_ref(),
        &settings,
    );
    let base = base.ok()?;
    let request = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .build();
    let request = request
        .ok()?
        .get(format!("{base}/deployments?api-version=2022-12-01"));
    let key = match &account {
        Some(own) => own["key"].as_str().map(str::to_owned),
        None => own.secrets.iter().find_map(|name| variable(name)),
    };
    let request = match (key, &account) {
        (Some(key), _) => request.header("api-key", key),
        (None, Some(account)) if own.uses(account) => {
            request.bearer_auth(azure(&base).await.ok()?.expose())
        }
        _ => return None,
    };
    let reply = request.send().await.ok()?.error_for_status().ok()?;
    let body = reply.bytes().await.ok()?;
    let body = serde_json::from_slice::<Value>(&body).ok()?;
    let mut found = body["data"]
        .as_array()?
        .iter()
        .filter(|own| own["status"] == "succeeded")
        .filter_map(|own| {
            Some(Deployment {
                name: own["id"].as_str()?.into(),
                model: own["model"].as_str()?.into(),
            })
        })
        .collect::<Vec<_>>();
    found.sort_by(|one, other| one.name.cmp(&other.name));
    Some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_take_what_the_account_says_and_nothing_else() {
        let none = Fields::new();
        let base = "https://${AZURE_RESOURCE_NAME}.openai.azure.com/openai/v1";
        let account = |name: &str| json!({"type":"key","metadata":{"resourceName":name}});
        let filled = |name: &str| fill(base, Some(&account(name)), &none);
        let own = "https://mine.openai.azure.com/openai/v1";
        assert_eq!(filled("mine").as_deref(), Ok(own));
        assert_eq!(filled("https://mine.openai.azure.com/").as_deref(), Ok(own));
        for wrong in ["evil.example/x", "a@evil.example", "a?b", "a#b", "${HOME}"] {
            assert!(filled(wrong).is_err(), "{wrong}");
        }
        assert!(fill(base, None, &none).is_err());
        let settings = json!({"resourceName":"theirs"});
        let settings = settings.as_object().unwrap();
        assert!(fill(base, None, settings).unwrap().contains("theirs"));
        assert!(
            fill(base, Some(&account("mine")), settings)
                .unwrap()
                .contains("mine")
        );
        let vertex = "https://${GOOGLE_VERTEX_ENDPOINT}/v1/projects/${GOOGLE_VERTEX_PROJECT}/locations/${GOOGLE_VERTEX_LOCATION}";
        let place = json!({"metadata":{"project":"p","location":"eu"}});
        assert_eq!(
            fill(vertex, Some(&place), &none).as_deref(),
            Ok("https://aiplatform.eu.rep.googleapis.com/v1/projects/p/locations/eu")
        );
    }

    #[test]
    fn a_vertex_key_opens_gemini_only() {
        let api = |wire| Api {
            vendor: Vendor::Vertex,
            wire,
        };
        let base = "https://${GOOGLE_VERTEX_ENDPOINT}/x";
        let key = json!({"type":"key"});
        let none = Fields::new();
        let own = |wire| address(api(wire), base, Some(&key), &none);
        assert_eq!(own(Wire::Gemini).as_deref(), Ok(EXPRESS));
        assert!(own(Wire::Messages).is_err());
    }

    #[test]
    fn a_gateway_passes_names_on() {
        let api = Api {
            vendor: Vendor::Gateway,
            wire: Wire::Messages,
        };
        let direct = "https://gateway.ai.cloudflare.com/v1/a/g/anthropic/v1";
        let rest = "https://api.cloudflare.com/client/v4/accounts/a/ai/v1";
        assert_eq!(native(direct), Some(("a", "g")));
        assert_eq!(
            name(api, direct, "anthropic/claude-opus-5.6"),
            "claude-opus-5-6"
        );
        assert_eq!(
            name(api, rest, "anthropic/claude-opus-5.6"),
            "anthropic/claude-opus-5.6"
        );
        assert_eq!(name(api, rest, "workers-ai/@cf/a/b"), "@cf/a/b");
    }

    #[test]
    fn answers_are_checked() {
        let own = find("cloudflare-ai-gateway").unwrap();
        let none = Fields::new();
        let answered = |answer: Value| own.answered(answer.as_object().unwrap(), &none, false);
        assert!(answered(json!({"accountId":"a"})).is_err());
        assert!(answered(json!({"accountId":"a","gatewayId":"g","other":"x"})).is_err());
        assert_eq!(
            answered(json!({"accountId":" a ","gatewayId":"g"})),
            Ok(json!({"accountId":"a","gatewayId":"g"}))
        );
        let aws = find("amazon-bedrock").unwrap();
        let answer = json!({"profile":"--debug"});
        assert!(
            aws.answered(answer.as_object().unwrap(), &none, true)
                .is_err()
        );
    }
}
