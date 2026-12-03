use crate::{
    desktop::{self, Job},
    model::{self, Error, Result, check, text},
    wifi::Wifi,
};
use crosspoint_desktop_status::{Device, Phase, Publisher, label};
use serde_json::{Value, json};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    sync::{Mutex as AsyncMutex, mpsc, oneshot},
    task::JoinSet,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

type Messages = mpsc::UnboundedSender<Value>;
type Confirmations = Arc<Mutex<HashMap<String, oneshot::Sender<Value>>>>;

pub struct Context {
    pub cancel: CancellationToken,
    pub form: bool,
    token: Option<Value>,
    last: Arc<Mutex<Option<Instant>>>,
    output: Messages,
    confirmations: Confirmations,
    mode_in_elicitation: bool,
    pub desktop: Option<Publisher>,
    job: Option<Job>,
}

impl Context {
    pub fn phase(&self, phase: Phase) {
        if let Some(job) = &self.job {
            job.phase(phase, None);
        }
    }

    pub fn observe(&self, device: Device) {
        if let Some(publisher) = &self.desktop {
            publisher.device(device);
        }
    }

    pub fn progress_callback(&self) -> impl Fn(usize, usize) + Send + Sync + 'static {
        let (token, cancel, last, output) = (
            self.token.clone(),
            self.cancel.clone(),
            self.last.clone(),
            self.output.clone(),
        );
        let job = self.job.clone();
        move |progress, total| {
            if cancel.is_cancelled() {
                return;
            }
            if let Some(job) = &job {
                job.phase(Phase::Sending, Some((progress, total)));
            }
            let Some(token) = &token else { return };
            let mut last = last.lock().unwrap();
            if progress < total && last.is_some_and(|time| time.elapsed() < Duration::from_secs(1))
            {
                return;
            }
            *last = Some(Instant::now());
            let _ = output.send(json!({"jsonrpc":"2.0","method":"notifications/progress","params":{
                "progressToken":token,"progress":progress,"total":total,
                "message":if progress == total {"Bytes sent. Waiting for SD verification"} else {"Sending bytes to the reader"}
            }}));
        }
    }

    pub async fn confirm(&self, message: String, field: &str, title: &str) -> Result<bool> {
        check(&self.cancel)?;
        let id = Uuid::new_v4().to_string();
        let (tx, rx) = oneshot::channel();
        self.confirmations.lock().unwrap().insert(id.clone(), tx);
        let mut params = json!({"message":message,"requestedSchema":{
            "type":"object","properties":{(field):{"type":"boolean","title":title}},"required":[field]
        }});
        if self.mode_in_elicitation {
            params["mode"] = json!("form");
        }
        let result = if self
            .output
            .send(json!({"jsonrpc":"2.0","id":id,"method":"elicitation/create","params":params}))
            .is_ok()
        {
            self.phase(Phase::AwaitingConfirmation);
            tokio::select! {
                _ = self.cancel.cancelled() => Err(Error::cancelled()),
                _ = tokio::time::sleep(Duration::from_secs(120)) => Err(Error::new("CONFIRMATION_REQUIRED", "The confirmation request timed out")),
                response = rx => response.map_err(|_| Error::cancelled()),
            }
        } else {
            Err(Error::cancelled())
        };
        self.confirmations.lock().unwrap().remove(&id);
        let result = result?;
        if result.get("error").is_some() {
            return Err(Error::new(
                "CONFIRMATION_REQUIRED",
                "The client could not collect interactive confirmation",
            ));
        }
        let accepted =
            result["result"]["action"] == "accept" && result["result"]["content"][field] == true;
        if accepted {
            self.phase(Phase::Running);
        }
        Ok(accepted)
    }
}

struct Catalog {
    definitions: Value,
    validators: HashMap<String, jsonschema::Validator>,
}
impl Catalog {
    fn new() -> Result<Self> {
        let data = include_str!("tools.json");
        let definitions: Value = serde_json::from_str(data).expect("built-in tool definitions");
        let mut validators = HashMap::new();
        for tool in definitions.as_array().expect("tool array") {
            let validator = jsonschema::options()
                .should_validate_formats(true)
                .build(&tool["inputSchema"])
                .map_err(|e| Error::new("SCHEMA_INVALID", e.to_string()))?;
            validators.insert(text(tool, "name").into(), validator);
        }
        Ok(Self {
            definitions,
            validators,
        })
    }

    fn validate(&self, name: &str, args: &mut Value) -> Result<()> {
        let validator = self
            .validators
            .get(name)
            .ok_or_else(|| Error::new("UNKNOWN_TOOL", "Tool not found"))?;
        // Apply the same whitespace normalization declared by the source schemas.
        if let Some(alias) = args["alias"].as_str() {
            args["alias"] = json!(alias.trim());
        }
        if let Some(coverage) = args.get_mut("coverage").and_then(Value::as_array_mut) {
            for token in coverage {
                if let Some(value) = token.as_str() {
                    *token = json!(value.trim());
                }
            }
        }
        normalize_integers(args);
        if !validator.is_valid(args) {
            return Err(Error::new(
                "INVALID_ARGUMENTS",
                "Arguments do not match the tool input schema",
            ));
        }
        Ok(())
    }
}

// JSON Schema treats numbers without a fractional part as integers.
fn normalize_integers(value: &mut Value) {
    match value {
        Value::Number(n) if n.is_f64() => {
            if let Some(number) = n
                .as_f64()
                .filter(|x| x.fract() == 0.0 && x.abs() <= 9007199254740991.0)
            {
                *value = json!(number as i64);
            }
        }
        Value::Array(items) => items.iter_mut().for_each(normalize_integers),
        Value::Object(items) => items.values_mut().for_each(normalize_integers),
        _ => {}
    }
}

fn rpc_error(id: Value, code: i32, message: &str) -> Value {
    json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}})
}

pub async fn run() -> std::result::Result<(), Box<dyn std::error::Error>> {
    if model::config("TRANSPORT").is_some_and(|mode| mode != "wifi") {
        return Err(Error::new("INVALID_TRANSPORT", "Set CROSSPIONT_TRANSPORT to wifi").into());
    }
    let catalog = Arc::new(Catalog::new()?);
    let backend = Arc::new(AsyncMutex::new(Wifi::new()?));
    let (desktop, desktop_writer) = desktop::start().unzip();
    let mut pending_label = None;
    let (output, mut messages) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        let mut stdout = tokio::io::stdout();
        while let Some(message) = messages.recv().await {
            let mut line = serde_json::to_vec(&message)?;
            line.push(b'\n');
            stdout.write_all(&line).await?;
            stdout.flush().await?;
        }
        Ok::<_, std::io::Error>(())
    });
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut workers = JoinSet::new();
    let running = Arc::new(Mutex::new(HashMap::<String, CancellationToken>::new()));
    let confirmations = Confirmations::default();
    let mut form = false;
    let mut mode_in_elicitation = true;
    loop {
        let line = tokio::select! {
            line = lines.next_line() => match line? { Some(line) => line, None => break },
            _ = workers.join_next(), if !workers.is_empty() => continue,
        };
        if line.trim().is_empty() {
            continue;
        }
        let message: Value = match serde_json::from_str(&line) {
            Ok(message) => message,
            Err(_) => {
                output.send(rpc_error(Value::Null, -32700, "Parse error"))?;
                continue;
            }
        };
        let id = message.get("id").cloned();
        let params = &message["params"];
        if message["jsonrpc"] != "2.0"
            || id
                .as_ref()
                .is_some_and(|id| !id.is_number() && !id.is_string())
        {
            output.send(rpc_error(Value::Null, -32600, "Invalid request"))?;
            continue;
        }
        match (message["method"].as_str(), id) {
            (None, Some(Value::String(id)))
                if message.get("result").is_some() || message.get("error").is_some() =>
            {
                if let Some(sender) = confirmations.lock().unwrap().remove(&id) {
                    let _ = sender.send(message);
                }
            }
            (Some("notifications/cancelled"), None) => {
                if let Some(token) = running
                    .lock()
                    .unwrap()
                    .get(&params["requestId"].to_string())
                {
                    token.cancel();
                }
            }
            (Some("notifications/initialized"), None) => {
                if let (Some(publisher), Some(client)) = (&desktop, pending_label.take()) {
                    publisher.initialized(client);
                }
            }
            (Some(_), None) => {}
            (None, _) => {
                output.send(rpc_error(Value::Null, -32600, "Invalid request"))?;
            }
            (Some(method), Some(id)) => {
                let result = match method {
                    "initialize" => {
                        if desktop.is_some() {
                            pending_label =
                                Some(params["clientInfo"]["name"].as_str().and_then(label));
                        }
                        let requested = text(params, "protocolVersion");
                        let version = match requested {
                            "2024-10-07" | "2024-11-05" | "2025-03-26" | "2025-06-18"
                            | "2025-11-25" => requested,
                            _ => "2025-11-25",
                        };
                        let capabilities = &params["capabilities"]["elicitation"];
                        form = capabilities.get("form").is_some();
                        mode_in_elicitation = version >= "2025-11-25";
                        json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":true}},
                            "serverInfo":{"name":"CrossPiont Reader MCP","version":env!("CARGO_PKG_VERSION")}})
                    }
                    "ping" => json!({}),
                    "tools/list" => json!({"tools":catalog.definitions}),
                    "tools/call" => {
                        let name = text(params, "name").to_owned();
                        let mut args = params
                            .get("arguments")
                            .cloned()
                            .unwrap_or_else(|| json!({}));
                        if name.is_empty() {
                            output.send(rpc_error(id, -32602, "Invalid tool name"))?;
                            continue;
                        }
                        if !catalog.validators.contains_key(&name) {
                            output.send(rpc_error(id, -32602, "Tool not found"))?;
                            continue;
                        }
                        let key = id.to_string();
                        let cancel = CancellationToken::new();
                        {
                            let mut active = running.lock().unwrap();
                            if active.contains_key(&key) {
                                output.send(rpc_error(id, -32600, "Request ID already in use"))?;
                                continue;
                            }
                            active.insert(key.clone(), cancel.clone());
                        }
                        let mut ctx = Context {
                            cancel,
                            form,
                            mode_in_elicitation,
                            desktop: desktop.clone(),
                            job: None,
                            token: params["_meta"]
                                .get("progressToken")
                                .filter(|t| t.is_number() || t.is_string())
                                .cloned(),
                            last: Arc::new(Mutex::new(None)),
                            output: output.clone(),
                            confirmations: confirmations.clone(),
                        };
                        let (catalog, backend, output, running) = (
                            catalog.clone(),
                            backend.clone(),
                            output.clone(),
                            running.clone(),
                        );
                        workers.spawn(async move {
                            let result = match catalog.validate(&name, &mut args) {
                                Ok(()) => {
                                    ctx.job = ctx.desktop.as_ref().and_then(|publisher| Job::queue(publisher, &name));
                                    tokio::select! {
                                        _ = ctx.cancel.cancelled() => Err(Error::cancelled()),
                                        mut wifi = backend.lock() => {
                                            ctx.phase(Phase::Running);
                                            let result = wifi.call(&name, &args, &ctx).await;
                                            wifi.observe_error(&ctx, result.as_ref().map(|value| text(value, "code")).unwrap_or_else(|error| &error.code));
                                            result
                                        }
                                    }
                                },
                                Err(e) => Err(e),
                            }.unwrap_or_else(|error| error.result());
                            if let Some(job) = ctx.job.as_ref() {
                                job.finish(&result);
                            }
                            let is_error = matches!(text(&result, "state"), "failed" | "cancelled" | "unknown");
                            running.lock().unwrap().remove(&key);
                            let _ = output.send(json!({"jsonrpc":"2.0","id":id,"result":{
                                "content":[{"type":"text","text":result.to_string()}],"structuredContent":result,"isError":is_error
                            }}));
                        });
                        continue;
                    }
                    _ => {
                        output.send(rpc_error(id, -32601, "Method not found"))?;
                        continue;
                    }
                };
                output.send(json!({"jsonrpc":"2.0","id":id,"result":result}))?;
            }
        }
    }
    for token in running.lock().unwrap().values() {
        token.cancel();
    }
    while workers.join_next().await.is_some() {}
    if let Some(publisher) = desktop {
        publisher.close();
    }
    drop(output);
    let protocol = writer.await;
    if let Some(writer) = desktop_writer {
        let _ = tokio::time::timeout(Duration::from_millis(250), async {
            while !writer.is_finished() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }
    protocol??;
    Ok(())
}
