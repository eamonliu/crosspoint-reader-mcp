use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader, Cursor, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, ChildStdin, Command, Stdio},
    sync::{Arc, Mutex, mpsc},
    thread,
    time::Duration,
};

const DEVICE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const BOOK: &[u8] = b"Original book";
const SLEEP: &[u8] = b"Original sleep screen";

struct Mcp {
    child: Child,
    stdin: Option<ChildStdin>,
    received: mpsc::Receiver<Value>,
    id: u64,
    confirm: bool,
    progress: Vec<Value>,
}

impl Mcp {
    fn new(root: &Path, address: &str) -> Self {
        Self::with_status(root, address, None)
    }

    fn with_status(root: &Path, address: &str, runtime: Option<&Path>) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_crosspoint-reader-mcp"));
        command.env_remove("CPLINK_DESKTOP_STATUS_DIR");
        if let Some(runtime) = runtime {
            command.env("CROSSPIONT_DESKTOP_STATUS_DIR", runtime);
        } else {
            command.env_remove("CROSSPIONT_DESKTOP_STATUS_DIR");
        }
        let mut child = command
            .env("TOKIO_WORKER_THREADS", "2")
            .env("CROSSPIONT_TRANSPORT", "wifi")
            .env("CROSSPIONT_WIFI_ADDRESS", address)
            .env("CROSSPIONT_STATE_DIR", root.join("state"))
            .env("CROSSPIONT_UPLOAD_ROOTS", root.join("uploads"))
            .env("CROSSPIONT_EXPORT_ROOT", root.join("exports"))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let stdout = child.stdout.take().unwrap();
        let (send, received) = mpsc::channel();
        thread::spawn(move || {
            for line in BufReader::new(stdout).lines() {
                let message = serde_json::from_str(&line.unwrap()).unwrap();
                if send.send(message).is_err() {
                    break;
                }
            }
        });
        let mut mcp = Self {
            child,
            stdin: Some(stdin),
            received,
            id: 0,
            confirm: true,
            progress: vec![],
        };
        let response = mcp.request(
            "initialize",
            json!({
                "protocolVersion":"2025-11-25","capabilities":{"elicitation":{"form":{}}},
                "clientInfo":{"name":"Rust integration test","version":"1"}
            }),
        );
        assert_eq!(response["protocolVersion"], "2025-11-25");
        mcp.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
        mcp
    }

    fn send(&mut self, message: Value) {
        writeln!(self.stdin.as_mut().unwrap(), "{message}").unwrap();
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        self.send(json!({"jsonrpc":"2.0","id":self.id,"method":method,"params":params}));
        loop {
            let msg = self
                .received
                .recv_timeout(Duration::from_secs(15))
                .expect("MCP response");
            match msg["method"].as_str() {
                Some("elicitation/create") => {
                    assert!(msg["params"]["message"].as_str().unwrap().contains(DEVICE));
                    self.send(json!({"jsonrpc":"2.0","id":msg["id"],"result":{
                        "action":"accept","content":{"confirm":self.confirm}
                    }}));
                }
                Some("notifications/progress") => self.progress.push(msg["params"].clone()),
                _ => {
                    assert_eq!(msg["id"], self.id);
                    assert!(!msg["result"].is_null(), "{msg}");
                    return msg["result"].clone();
                }
            }
        }
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        let response = self.request(
            "tools/call",
            json!({
                "name":format!("epaper_{name}"),"arguments":args,"_meta":{"progressToken":name}
            }),
        );
        let result = &response["structuredContent"];
        assert_eq!(
            serde_json::from_str::<Value>(response["content"][0]["text"].as_str().unwrap())
                .unwrap(),
            *result
        );
        assert_eq!(
            response["isError"],
            matches!(
                result["state"].as_str(),
                Some("failed" | "unknown" | "cancelled")
            )
        );
        result.clone()
    }

    fn ok(&mut self, name: &str, args: Value) -> Value {
        let result = self.call(name, args);
        assert_eq!(result["state"], "completed", "{name}: {result}");
        result["data"].clone()
    }
}
impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct State {
    id: String,
    reports_identity: bool,
    embedded_fonts: bool,
    model: &'static str,
    version: &'static str,
    uptime: u32,
    folders: BTreeSet<String>,
    files: BTreeMap<String, Vec<u8>>,
    settings: Value,
    writes: Vec<String>,
    lose_reply: bool,
    corrupt_download: bool,
    upload_barrier: Option<Barrier>,
    download_barrier: Option<Barrier>,
    deny_saved_data: bool,
    crossink: bool,
    vector_fonts: Option<bool>,
    settings_to_persist: Option<Vec<u8>>,
    networks: Vec<Value>,
    servers: Vec<Value>,
}

impl State {
    fn new() -> Self {
        Self {
            id: DEVICE.into(),
            reports_identity: true,
            embedded_fonts: false,
            model: "X3",
            version: "2.0.0",
            uptime: 300,
            folders: [
                "/",
                "/books",
                "/小说",
                "/.crosspoint",
                "/XTCache",
                "/不可访问",
            ]
            .into_iter()
            .map(str::to_owned)
            .collect(),
            files: [
                ("/books/First.txt", BOOK),
                ("/小说/故事.txt", BOOK),
                ("/Root.XTCH", BOOK),
                ("/.crosspoint/secret.txt", BOOK),
                ("/XTCache/hidden.txt", BOOK),
                ("/sleep.bmp", SLEEP),
            ]
            .into_iter()
            .map(|(name, b)| (name.into(), b.to_vec()))
            .collect(),
            settings: json!({"fontFamily":0,"fontSize":0,"screenInverted":0,"sleepScreen":0,"dictionaryName":0}),
            writes: Vec::new(),
            lose_reply: false,
            corrupt_download: false,
            upload_barrier: None,
            download_barrier: None,
            deny_saved_data: false,
            crossink: false,
            vector_fonts: None,
            settings_to_persist: None,
            networks: vec![
                json!({"ssid":"Home","hasPassword":true,"isLastConnected":true,"password":"network-test-secret"}),
            ],
            servers: vec![
                json!({"name":"Library","url":"https://books.example/opds?token=query-test-secret",
                "username":"reader","hasPassword":true,"password":"opds-test-secret",
                "headers":[{"name":"Authorization","hasValue":true,"value":"header-test-secret"}]}),
            ],
        }
    }

    fn handle(&mut self, req: &Request) -> Option<(u16, Vec<u8>)> {
        let json = |v: Value| Some((200, v.to_string().into_bytes()));
        let empty = |code| Some((code, vec![]));
        let path = req.get("path");
        match (req.method.as_str(), req.url.path()) {
            ("GET", "/api/status") => {
                assert_eq!(req.get("plugin").as_deref(), Some("cp-link-mcp"));
                let mut status = json!({"firmwareFamily":"crosspoint","version":self.version,"device":self.model,
                    "mode":"STA","rssi":-53,"uptime":self.uptime,"embeddedFonts":self.embedded_fonts});
                if self.reports_identity {
                    status["deviceId"] = json!(self.id);
                }
                json(status)
            }
            ("GET", "/api/status-bars") if self.crossink => json(json!({"layouts":[]})),
            ("GET", "/api/files") => {
                let path = path.unwrap();
                if path == "/不可访问" {
                    return empty(403);
                }
                if !self.crossink {
                    assert!(!matches!(path.as_str(), "/.crosspoint" | "/XTCache"));
                } else if self.deny_saved_data && path.starts_with("/.") {
                    return empty(403);
                }
                let entries: Vec<_> = self
                    .folders
                    .iter()
                    .filter(|p| *p != "/" && parent(p) == path)
                    .map(|p| json!({"name":basename(p),"size":0,"isDirectory":true}))
                    .chain(self.files.iter().filter(|(p, _)| parent(p) == path).map(
                        |(p, b)| json!({"name":basename(p),"size":b.len(),"isDirectory":false}),
                    ))
                    .collect();
                json(Value::Array(entries))
            }
            ("GET", "/download") => {
                let path = path.unwrap();
                if self.deny_saved_data && path.starts_with("/.crosspoint/") {
                    return empty(403);
                }
                let Some(bytes) = self.files.get(&path) else {
                    return empty(404);
                };
                let mut bytes = bytes.clone();
                if let Some(barrier) = self.download_barrier.take() {
                    barrier.wait();
                }
                if self.corrupt_download && !bytes.is_empty() {
                    bytes[0] ^= 0x80;
                }
                Some((200, bytes))
            }
            ("GET", "/api/settings") => {
                let sizes = if self.settings["fontFamily"] == 0 {
                    ["12 pt", "14 pt"]
                } else {
                    ["20 pt", "24 pt"]
                };
                let mut settings = json!([
                    {"key":"fontFamily","name":"Font","value":self.settings["fontFamily"],"type":"enum","options":["Built-in","Fixture"]},
                    {"key":"fontSize","name":"Size","value":self.settings["fontSize"],"type":"enum","options":sizes},
                    {"key":"screenInverted","name":"Invert","value":self.settings["screenInverted"],"type":"toggle"},
                    {"key":"koPassword","name":"Password","value":1,"type":"toggle"},
                    {"key":"sleepScreen","name":"Sleep","value":self.settings["sleepScreen"],"type":"enum",
                        "options":["0","1","2","3","4","5","6","7","8"]}
                ]);
                if self.crossink {
                    settings[4]["options"] =
                        json!((0..13).map(|mode| mode.to_string()).collect::<Vec<_>>());
                    return json(settings);
                }
                for key in [
                    "vocabularyHistoryEnabled",
                    "libraryRecentOpenedOnly",
                    "showFileExtensions",
                    "sideButtonFollowOrientation",
                    "koSyncOnSleep",
                ] {
                    if let Some(value) = self.settings.get(key) {
                        settings
                            .as_array_mut()
                            .unwrap()
                            .push(json!({"key":key,"name":key,"value":value,"type":"toggle"}));
                    }
                }
                let mut dictionaries = vec!["None".to_owned()];
                for path in self
                    .files
                    .keys()
                    .filter(|path| path.starts_with("/dictionaries/") && path.ends_with(".idx"))
                {
                    dictionaries.push(basename(parent(path)).to_owned());
                }
                if dictionaries.len() > 1 {
                    settings.as_array_mut().unwrap().push(json!({"key":"dictionaryName","name":"Dictionary",
                        "value":self.settings["dictionaryName"],"type":"enum","options":dictionaries}));
                }
                json(settings)
            }
            ("POST", "/api/settings") => {
                let values: Value = serde_json::from_slice(&req.body).unwrap();
                for (key, value) in values.as_object().unwrap() {
                    assert!(self.settings.get(key).is_some());
                    self.settings[key] = value.clone();
                }
                if let Some(settings) = self.settings_to_persist.as_ref() {
                    self.files
                        .insert("/.crosspoint/settings.json".into(), settings.clone());
                }
                self.writes.push(values.to_string());
                if self.lose_reply {
                    return None;
                }
                empty(200)
            }
            ("GET", route @ ("/api/wifi" | "/api/opds")) => {
                let records = if route == "/api/wifi" {
                    &self.networks
                } else {
                    &self.servers
                };
                json(json!(
                    records
                        .iter()
                        .enumerate()
                        .map(|(index, record)| {
                            let mut record = record.clone();
                            record["index"] = json!(index);
                            record
                        })
                        .collect::<Vec<_>>()
                ))
            }
            (
                "POST",
                route @ ("/api/wifi" | "/api/opds" | "/api/wifi/delete" | "/api/opds/delete"),
            ) => {
                let is_wifi = route.contains("wifi");
                let records = if is_wifi {
                    &mut self.networks
                } else {
                    &mut self.servers
                };
                let mut write: Value = serde_json::from_slice(&req.body).unwrap();
                let index = write
                    .as_object_mut()
                    .unwrap()
                    .remove("index")
                    .and_then(|v| v.as_u64());
                if route.ends_with("/delete") {
                    records.remove(index.unwrap() as usize);
                } else {
                    let password = write["password"].as_str().is_some_and(|s| !s.is_empty());
                    if let Some(index) = index {
                        let previous = &mut records[index as usize];
                        if write.get("password").is_some() {
                            write["hasPassword"] = json!(password);
                        }
                        previous
                            .as_object_mut()
                            .unwrap()
                            .extend(write.as_object_mut().unwrap().clone());
                    } else {
                        write["hasPassword"] = json!(password);
                        if is_wifi {
                            write["isLastConnected"] = json!(false);
                        }
                        records.push(write);
                    }
                }
                self.writes.push(route.to_owned());
                if self.lose_reply {
                    return None;
                }
                empty(200)
            }
            ("GET", "/api/fonts") => {
                let files: Vec<_> = self
                    .files
                    .iter()
                    .filter(|(p, _)| parent(p) == "/.fonts/Fixture")
                    .map(|(p, b)| json!({"name":basename(p),"size":b.len()}))
                    .collect();
                let sizes: Vec<_> = files
                    .iter()
                    .map(|x| {
                        let name = x["name"].as_str().unwrap();
                        if name.ends_with(".ttf") {
                            0
                        } else {
                            name.split_once('_')
                                .unwrap()
                                .1
                                .trim_end_matches(".cpfont")
                                .parse::<u8>()
                                .unwrap()
                        }
                    })
                    .collect();
                let families = if files.is_empty() {
                    vec![]
                } else {
                    vec![json!({"name":"Fixture","sizes":sizes,"files":files})]
                };
                let mut registry = json!({"maxFamilies":32,"families":families});
                if let Some(vector_fonts) = self.vector_fonts {
                    registry["vectorFonts"] = json!(vector_fonts);
                }
                json(registry)
            }
            ("POST", "/api/fonts/upload") => {
                assert!(req.body.starts_with(format!("--{}\r\nContent-Disposition: form-data; name=\"family\"\r\n\r\nFixture\r\n",req.boundary()).as_bytes()));
                let (name, bytes) = req.file();
                assert!(
                    self.files
                        .insert(format!("/.fonts/Fixture/{name}"), bytes.to_vec())
                        .is_none()
                );
                if self.lose_reply {
                    return None;
                }
                json(json!({"ok":true}))
            }
            ("POST", "/upload") => {
                let (name, bytes) = req.file();
                let path = join(&path.unwrap(), name);
                if self.files.contains_key(&path) && req.get("overwrite").as_deref() != Some("1") {
                    return Some((400, format!("File already exists: {name}").into_bytes()));
                }
                self.files.insert(path, bytes.to_vec());
                if let Some(barrier) = self.upload_barrier.take() {
                    barrier.wait();
                }
                if self.lose_reply {
                    return None;
                }
                Some((
                    200,
                    format!("File uploaded successfully: {name}").into_bytes(),
                ))
            }
            ("POST", route @ ("/mkdir" | "/move" | "/rename" | "/delete")) => {
                self.writes.push(route.into());
                let form = reqwest::Url::parse(&format!(
                    "http://reader/?{}",
                    std::str::from_utf8(&req.body).unwrap()
                ))
                .unwrap();
                let get = |key| {
                    form.query_pairs()
                        .find(|(k, _)| k == key)
                        .unwrap()
                        .1
                        .into_owned()
                };
                let path = get("path");
                match route {
                    "/mkdir" => {
                        self.folders.insert(join(&path, &get("name")));
                    }
                    "/move" => {
                        let bytes = self.files.remove(&path).unwrap();
                        self.files
                            .insert(join(&get("dest"), basename(&path)), bytes);
                    }
                    "/rename" => {
                        let bytes = self.files.remove(&path).unwrap();
                        self.files.insert(join(parent(&path), &get("name")), bytes);
                    }
                    _ => {
                        self.files.remove(&path).unwrap();
                    }
                }
                if self.lose_reply {
                    return None;
                }
                empty(200)
            }
            _ => empty(404),
        }
    }
}
fn parent(path: &str) -> &str {
    let (root, _) = path.rsplit_once('/').unwrap();
    if root.is_empty() { "/" } else { root }
}
fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap()
}
fn join(dir: &str, file: &str) -> String {
    format!("{}/{file}", dir.trim_end_matches('/'))
}

struct Request {
    method: String,
    url: reqwest::Url,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}
impl Request {
    fn get(&self, key: &str) -> Option<String> {
        self.url
            .query_pairs()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.into_owned())
    }
    fn boundary(&self) -> &str {
        self.headers["content-type"]
            .split_once("boundary=")
            .unwrap()
            .1
    }
    fn file(&self) -> (&str, &[u8]) {
        let start = self
            .body
            .windows(10)
            .position(|s| s == b"filename=\"")
            .unwrap()
            + 10;
        let end = start + self.body[start..].iter().position(|&b| b == b'"').unwrap();
        let name = std::str::from_utf8(&self.body[start..end]).unwrap();
        let data = end
            + self.body[end..]
                .windows(4)
                .position(|s| s == b"\r\n\r\n")
                .unwrap()
            + 4;
        let suffix = format!("\r\n--{}--\r\n", self.boundary());
        assert!(self.body.ends_with(suffix.as_bytes()));
        (name, &self.body[data..self.body.len() - suffix.len()])
    }
}

struct Reader {
    addr: String,
    state: Arc<Mutex<State>>,
    stop: mpsc::Sender<()>,
    thread: Option<thread::JoinHandle<()>>,
}
impl Reader {
    fn new() -> Self {
        let socket = TcpListener::bind("127.0.0.1:0").unwrap();
        socket.set_nonblocking(true).unwrap();
        let addr = socket.local_addr().unwrap().to_string();
        let state = Arc::new(Mutex::new(State::new()));
        let handler = state.clone();
        let (stop, signal) = mpsc::channel();
        let thread = thread::spawn(move || {
            while signal.try_recv().is_err() {
                match socket.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        let handler = handler.clone();
                        thread::spawn(move || handle_connection(stream, &handler));
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(2))
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        });
        Self {
            addr,
            state,
            stop,
            thread: Some(thread),
        }
    }
}
impl Drop for Reader {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        let result = self.thread.take().unwrap().join();
        if !thread::panicking() {
            result.unwrap();
        }
    }
}

fn handle_connection(mut stream: TcpStream, handler: &Mutex<State>) {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut http = BufReader::new(&mut stream);
    let mut line = String::new();
    if http.read_line(&mut line).unwrap() == 0 {
        return;
    }
    let mut pieces = line.split_ascii_whitespace();
    let method = pieces.next().unwrap().to_owned();
    let url = reqwest::Url::parse(&format!("http://reader{}", pieces.next().unwrap())).unwrap();
    let mut headers = BTreeMap::new();
    loop {
        line.clear();
        if http.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
            break;
        }
        let (name, value) = line.split_once(':').unwrap();
        headers.insert(name.to_ascii_lowercase(), value.trim().to_owned());
    }
    let mut body = vec![
        0;
        headers
            .get("content-length")
            .map(|s| s.parse().unwrap())
            .unwrap_or(0)
    ];
    http.read_exact(&mut body).unwrap();
    if let Some((status, bytes)) = handler.lock().unwrap().handle(&Request {
        method,
        url,
        headers,
        body,
    }) {
        let _ = write!(
            stream,
            "HTTP/1.1 {status} Reader\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            bytes.len()
        );
        let _ = stream.write_all(&bytes);
    }
}

fn local() -> tempfile::TempDir {
    let root = tempfile::tempdir().unwrap();
    for dir in ["uploads", "exports"] {
        fs::create_dir(root.path().join(dir)).unwrap();
    }
    root
}
fn fixture(root: &Path) -> PathBuf {
    let path = root.join("uploads/Fixture.ttf");
    fs::write(&path, include_bytes!("fixtures/font-builder-test.ttf")).unwrap();
    path
}

#[test]
fn builds_v4_font_offline_and_matches_original_output() {
    let root = local();
    let path = fixture(root.path());
    let mut mcp = Mcp::new(root.path(), "127.0.0.1:0");
    let mut args = json!({"local_path":path,"bold_path":path,"font_family_name":"Fixture","sizes":[14.0,12,12],"coverage":[" cjk-sc "]});
    let data = mcp.ok("build_font", args.clone());
    assert_eq!(
        data["files"][0]["sha256"],
        "237cc1acd4a25fc7c753c2d71d845fa82249d0e916ccebc5ba2ae466c4210060"
    );
    assert_eq!(
        data["files"][1]["sha256"],
        "3b25d34b93d9fd4bf98bddc6569dd90f9251cc68eb5ef0c979469d79b87e27ae"
    );
    let name = data["files"][0]["local_path"].as_str().unwrap();
    assert_eq!(
        &fs::read(name).unwrap()[..14],
        b"CPFONT\0\0\x04\0\x01\0\x02\0"
    );
    assert_eq!(
        mcp.call("build_font", args.clone())["code"],
        "EXPORT_EXISTS"
    );
    args["coverage"] = json!(["unknown-coverage"]);
    assert_eq!(mcp.call("build_font", args)["code"], "FONT_COVERAGE");
    assert_eq!(mcp.call("get_status", json!({}))["code"], "NO_DEVICE_FOUND");
}

#[test]
fn manages_wifi_reader_via_stdio() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    assert_eq!(
        mcp.request("tools/list", json!({}))["tools"]
            .as_array()
            .unwrap()
            .len(),
        35
    );
    let found = mcp.ok("discover_devices", json!({}));
    assert_eq!(found["devices"][0]["device_id"], DEVICE);
    assert_eq!(
        found["selection"],
        json!({"state":"ready","device_index":0})
    );
    mcp.ok("select_device", json!({"device_id":DEVICE}));
    reader.state.lock().unwrap().id = "b".repeat(64);
    assert_eq!(
        mcp.ok("discover_devices", json!({}))["selection"]["state"],
        "selected_missing"
    );
    assert_eq!(
        mcp.call("get_status", json!({}))["code"],
        "SELECTED_DEVICE_NOT_FOUND"
    );
    reader.state.lock().unwrap().id = DEVICE.to_owned();
    assert_eq!(
        mcp.ok("set_device_alias", json!({"alias":" 书房 X3 "}))["alias"],
        "书房 X3"
    );
    assert_eq!(
        mcp.ok("discover_devices", json!({}))["devices"][0]["alias"],
        "书房 X3"
    );
    assert_eq!(mcp.ok("get_status", json!({}))["rssi_dbm"], -53);
    assert_eq!(
        mcp.ok("get_capabilities", json!({}))["tools"]
            .as_array()
            .unwrap()
            .len(),
        32
    );
    reader.state.lock().unwrap().id = "b".repeat(64);
    assert_eq!(
        mcp.call("get_status", json!({}))["code"],
        "SELECTED_DEVICE_NOT_FOUND"
    );
    reader.state.lock().unwrap().id = DEVICE.into();

    let mut args = json!({"category":"books","limit":1});
    let (mut paths, mut skipped) = (BTreeSet::new(), BTreeSet::new());
    loop {
        let page = mcp.ok("list_files", args.clone());
        for book in page["entries"].as_array().unwrap() {
            paths.insert(book["device_path"].as_str().unwrap().to_owned());
        }
        for dir in page["skipped_directories"].as_array().unwrap() {
            skipped.insert(dir.as_str().unwrap().to_owned());
        }
        if page["next_cursor"].is_null() {
            break;
        }
        args["cursor"] = page["next_cursor"].clone();
    }
    assert_eq!(
        paths,
        BTreeSet::from([
            "/Root.XTCH".into(),
            "/books/First.txt".into(),
            "/小说/故事.txt".into()
        ])
    );
    assert_eq!(skipped, BTreeSet::from(["/不可访问".into()]));
    assert_eq!(
        mcp.ok(
            "get_file_info",
            json!({"category":"books","device_path":"/Root.XTCH"})
        )["size"],
        BOOK.len()
    );
    let dl = json!({"rel_path":"First.txt"});
    assert_eq!(
        fs::read(
            mcp.ok("download_ebook", dl.clone())["local_path"]
                .as_str()
                .unwrap()
        )
        .unwrap(),
        BOOK
    );
    assert_eq!(mcp.call("download_ebook", dl)["code"], "EXPORT_EXISTS");

    let book = root.path().join("uploads/读书.txt");
    fs::write(&book, b"Uploaded contents").unwrap();
    let upload = json!({"local_path":book,"target_subdir":"新建"});
    assert_eq!(
        mcp.ok("upload_ebook", upload.clone())["checksum_verified"],
        true
    );
    assert!(
        mcp.progress
            .iter()
            .any(|msg| msg["progressToken"] == "upload_ebook" && msg["progress"] == 17)
    );
    assert_eq!(mcp.call("upload_ebook", upload)["code"], "TARGET_EXISTS");
    assert_eq!(
        mcp.call(
            "upload_ebook",
            json!({"local_path":root.path().join("exports/First.txt")})
        )["code"],
        "FILE_SCOPE"
    );
    reader.state.lock().unwrap().corrupt_download = true;
    let corrupted = mcp.call("upload_ebook", json!({"local_path":book}));
    assert_eq!(
        (corrupted["state"].as_str(), corrupted["code"].as_str()),
        (Some("unknown"), Some("UNVERIFIED_COMMIT"))
    );
    reader.state.lock().unwrap().corrupt_download = false;

    let plan = mcp.ok(
        "organize_library",
        json!({"action":"mkdir","destination":"/归档"}),
    );
    let mut apply = json!({"plan_id":plan["plan_id"],"confirmed":false});
    assert_eq!(
        mcp.call("apply_library_plan", apply.clone())["code"],
        "CONFIRMATION_REQUIRED"
    );
    apply["confirmed"] = json!(true);
    mcp.confirm = false;
    assert_eq!(
        mcp.call("apply_library_plan", apply.clone())["state"],
        "cancelled"
    );
    mcp.confirm = true;
    mcp.ok("apply_library_plan", apply.clone());
    assert_eq!(
        mcp.call("apply_library_plan", apply)["code"],
        "PLAN_EXPIRED"
    );
    let plan = mcp.ok(
        "organize_library",
        json!({"action":"move","device_path":"/小说/故事.txt","destination":"/归档"}),
    );
    assert!(plan["reading_data_warning"].is_string());
    let move_args = json!({"plan_id":plan["plan_id"],"confirmed":true});
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert("/小说/故事.txt".into(), vec![b'x'; BOOK.len()]);
    assert_eq!(
        mcp.call("apply_library_plan", move_args.clone())["code"],
        "PLAN_CONFLICT"
    );
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert("/小说/故事.txt".into(), BOOK.to_vec());
    reader.state.lock().unwrap().lose_reply = true;
    assert_eq!(mcp.ok("apply_library_plan", move_args)["verified"], true);
    reader.state.lock().unwrap().lose_reply = false;
    for args in [
        json!({"action":"rename","device_path":"/归档/故事.txt","new_name":"读完.txt"}),
        json!({"action":"delete","device_path":"/归档/读完.txt"}),
    ] {
        let plan = mcp.ok("organize_library", args);
        mcp.ok(
            "apply_library_plan",
            json!({"plan_id":plan["plan_id"],"confirmed":true}),
        );
    }

    let current = mcp.ok("get_settings", json!({}));
    assert_eq!(current["snapshot"]["screenInverted"], false);
    assert!(!current.to_string().contains("koPassword"));
    assert_eq!(
        mcp.call("update_settings", json!({"values":{"koPassword":true}}))["code"],
        "INVALID_ARGUMENTS"
    );
    let values = json!({"fontFamily":"Fixture","fontSize":"24 pt","screenInverted":true});
    let changes = mcp.ok("update_settings", json!({"values":values,"preview":true}));
    assert_eq!(changes["changes"]["fontSize"]["state"], "depends_on_font");
    let changes = mcp.ok(
        "update_settings",
        json!({"values":values,"baseline":{"fontFamily":"Built-in"}}),
    );
    assert_eq!(changes["changes"]["fontSize"]["state"], "applied");
    assert_eq!(
        mcp.call(
            "update_settings",
            json!({"values":values,"baseline":{"fontFamily":"Built-in"}})
        )["code"],
        "SETTINGS_CONFLICT"
    );
    mcp.ok(
        "reading_profile_save",
        json!({"name":"夜读","export_name":"夜读.json"}),
    );
    assert_eq!(
        mcp.ok("reading_profile_list", json!({}))["profiles"],
        json!(["夜读"])
    );
    reader.state.lock().unwrap().settings["screenInverted"] = json!(0);
    mcp.ok("reading_profile_apply", json!({"name":"夜读"}));
    assert_eq!(reader.state.lock().unwrap().settings["screenInverted"], 1);

    let font = fixture(root.path());
    let args =
        json!({"local_path":font,"font_family_name":"Fixture","sizes":[12],"activate_now":true});
    let installed = mcp.ok("install_font", args.clone());
    assert_eq!(installed["activation"], "verified");
    assert_eq!(
        installed["files"][0]["path"],
        "/.fonts/Fixture/Fixture_12.cpfont"
    );
    assert_eq!(
        mcp.ok("list_fonts", json!({}))["families"][0]["sizes"],
        json!([12])
    );
    assert_eq!(mcp.call("install_font", args)["code"], "TARGET_EXISTS");
    reader.state.lock().unwrap().lose_reply = true;
    let args = json!({"local_path":font,"font_family_name":"Fixture","sizes":[14]});
    assert_eq!(
        mcp.call("install_font", args.clone())["code"],
        "FONT_UPLOAD_UNVERIFIED"
    );
    reader.state.lock().unwrap().lose_reply = false;
    assert_eq!(mcp.call("install_font", args)["code"], "TARGET_EXISTS");

    let picture = root.path().join("uploads/dark.png");
    image::RgbImage::from_pixel(20, 30, image::Rgb([0, 0, 255]))
        .save(&picture)
        .unwrap();
    let preview = mcp.ok(
        "set_sleep_image",
        json!({"local_path":picture,"orientation":"landscape"}),
    );
    assert_eq!(
        (preview["width"].as_u64(), preview["height"].as_u64()),
        (Some(792), Some(528))
    );
    assert_eq!(reader.state.lock().unwrap().files["/sleep.bmp"], SLEEP);
    assert_eq!(
        mcp.call(
            "set_sleep_image",
            json!({"local_path":picture,"preview":false})
        )["code"],
        "TARGET_EXISTS"
    );
    let args = json!({"local_path":picture,"preview":false,"replace":true});
    let result = mcp.ok("set_sleep_image", args);
    assert_eq!(
        fs::read(result["backup"]["local_path"].as_str().unwrap()).unwrap(),
        SLEEP
    );
    assert_eq!(result["pending_device_confirmation"], true);
    let state = reader.state.lock().unwrap();
    assert_eq!(state.settings["sleepScreen"], 2);
    let bmp = &state.files["/sleep.bmp"];
    assert_eq!(&bmp[..2], b"BM");
    assert_eq!(u16::from_le_bytes(bmp[28..30].try_into().unwrap()), 2);
    assert_eq!(
        &bmp[54..70],
        &[
            0, 0, 0, 0, 85, 85, 85, 0, 170, 170, 170, 0, 255, 255, 255, 0
        ]
    );
    assert_eq!(bmp[bmp.len() - 1], 0x55);
}

#[test]
fn reads_persisted_book_data_and_rejects_ambiguous_records() {
    const BOOK_PATH: &str = "/books/Story.epub";
    const PROGRESS: &str = "/.crosspoint/epub_1456906889/progress.bin";
    const CLIPPINGS: &str = "/.crosspoint/clippings/epub_1456906889.bin";
    const BOOKMARKS: &str = "/.crosspoint/bookmarks/books_Story.json";
    let root = local();
    let reader = Reader::new();
    reader.state.lock().unwrap().model = "sticky";
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    assert_eq!(
        mcp.call("list_recent_books", json!({}))["code"],
        "NO_SAVED_DATA"
    );
    {
        let mut state = reader.state.lock().unwrap();
        state.folders.remove("/不可访问");
        state.files.insert(BOOK_PATH.into(), BOOK.to_vec());
        state.files.insert(
            "/.crosspoint/recent.json".into(),
            serde_json::to_vec(&json!({"books":[
                {"path":BOOK_PATH,"title":"Story","author":"Author","coverBmpPath":"private-path"},
                {"path":"/missing.epub","title":"Missing"},
                {"path":"/.crosspoint/secret.txt","title":"private-title"}
            ]}))
            .unwrap(),
        );
        state
            .files
            .insert(PROGRESS.into(), vec![2, 0, 3, 0, 8, 0, 42, 0, 0, 0]);
        state.files.insert(
            "/.crosspoint/xtc_4137387391/progress.bin".into(),
            42u32.to_le_bytes().to_vec(),
        );
        state.files.insert(BOOKMARKS.into(),serde_json::to_vec(&json!({"bookmarks":[
            {"xpath":"/body/p[4]","percentage":0.4,"name":"Saved point","summary":"A summary","si":2,"pc":8,
             "pp":3000,"vo":42,"acct":"sensitive-account"},
            {"si":1,"name":"Removed bookmark","del":true}
        ]})).unwrap());
        state
            .files
            .insert(format!("{CLIPPINGS}.bak"), clipping_fixture(BOOK_PATH));
        let mut deleted = vec![0; 66];
        deleted[0] = b'b';
        deleted[65] = b't'; // Partial deletion entries are ignored.
        state.files.insert(format!("{CLIPPINGS}.deleted"), deleted);
    }
    let result = mcp.ok("list_recent_books", json!({"check_exists":true}));
    assert_eq!(result["books"].as_array().unwrap().len(), 2);
    assert_eq!(result["books"][0]["device_path"], BOOK_PATH);
    assert_eq!(result["books"][0]["exists"], true);
    assert_eq!(result["books"][1]["exists"], false);
    assert!(!result.to_string().contains("private-"));
    let progress = mcp.ok(
        "get_reading_progress",
        json!({"device_path":"/books/story.epub"}),
    );
    assert_eq!(progress["spine_index"], 2);
    assert_eq!(progress["chapter_page_index"], 3);
    assert_eq!(progress["chapter_page_count"], 8);
    assert_eq!(progress["visible_text_offset"], 42);
    assert_eq!(
        mcp.ok("get_reading_progress", json!({"device_path":"/Root.XTCH"}))["page_index"],
        42
    );
    assert_eq!(
        mcp.call(
            "get_reading_progress",
            json!({"device_path":"/books/Unknown.epub"})
        )["code"],
        "FILE_NOT_FOUND"
    );
    assert_eq!(
        mcp.call(
            "get_reading_progress",
            json!({"device_path":"/books/First.txt"})
        )["code"],
        "UNSUPPORTED_FORMAT"
    );
    let bookmarks = mcp.ok(
        "list_bookmarks",
        json!({"device_path":BOOK_PATH,"output_name":"bookmarks.json"}),
    );
    assert_eq!(bookmarks["total"], 1);
    assert_eq!(bookmarks["bookmarks"][0]["name"], "Saved point");
    assert!(!bookmarks.to_string().contains("sensitive-account"));
    assert!(root.path().join("exports/bookmarks.json").is_file());
    let clipping = mcp.ok(
        "export_clippings",
        json!({"device_path":BOOK_PATH,"output_name":"clippings.md","format":"markdown"}),
    );
    assert_eq!(clipping["schema_version"], 4);
    assert_eq!(clipping["total"], 1);
    assert_eq!(clipping["clippings"][0]["text"], "A saved quotation");
    assert_eq!(clipping["clippings"][0]["start_visible_text_offset"], 42);
    assert!(
        fs::read_to_string(root.path().join("exports/clippings.md"))
            .unwrap()
            .contains("> A saved quotation")
    );
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert("/books_Story.epub".into(), BOOK.to_vec());
    assert_eq!(
        mcp.call("list_bookmarks", json!({"device_path":BOOK_PATH}))["code"],
        "READING_DATA_CONFLICT"
    );
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert(PROGRESS.into(), vec![0, 1, 2, 3, 4]);
    assert_eq!(
        mcp.call("get_reading_progress", json!({"device_path":BOOK_PATH}))["code"],
        "UNSUPPORTED_FORMAT"
    );
    reader.state.lock().unwrap().deny_saved_data = true;
    assert_eq!(
        mcp.call("list_recent_books", json!({}))["code"],
        "ACCESS_DENIED"
    );
    assert!(reader.state.lock().unwrap().writes.is_empty());
}

fn clipping_fixture(path: &str) -> Vec<u8> {
    let mut bytes = vec![4, 2, 0];
    for value in ["Story", "Author", path] {
        bytes.extend((value.len() as u32).to_le_bytes());
        bytes.extend(value.as_bytes());
    }
    for (id, text) in [(b'a', "A saved quotation"), (b'b', "Deleted text")] {
        for field in [2u16, 3, 3, 8, 1, 3, 3, 4] {
            bytes.extend(field.to_le_bytes());
        }
        for field in [1_700_000_000u32, 0, 42, 64] {
            bytes.extend(field.to_le_bytes());
        }
        bytes.extend(1u64.to_le_bytes());
        bytes.push(0);
        let mut ident = [0; 65];
        ident[0] = id;
        bytes.extend(ident);
        let mut chapter = [0; 48];
        chapter[..3].copy_from_slice(b"One");
        bytes.extend(chapter);
        bytes.extend((text.len() as u16).to_le_bytes());
        bytes.extend(text.as_bytes());
    }
    bytes
}

#[test]
fn manages_saved_credentials_without_echoing_secrets() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let networks = mcp.ok("list_wifi", json!({}));
    assert!(!networks.to_string().contains("network-test-secret"));
    assert_eq!(
        mcp.call("manage_wifi", json!({"action":"add","ssid":"Home"}))["code"],
        "CREDENTIAL_CONFLICT"
    );
    let password = root.path().join("uploads/password.txt");
    fs::write(&password, b"new-test-password\n").unwrap();
    let result = mcp.ok(
        "manage_wifi",
        json!({"action":"add","ssid":"Guest","password_path":password}),
    );
    assert_eq!(result["networks"][1]["has_password"], true);
    assert!(!result.to_string().contains("new-test-password"));
    assert_eq!(
        mcp.call(
            "manage_wifi",
            json!({"action":"delete","index":1,"revision":networks["revision"],
        "confirmed":true})
        )["code"],
        "CREDENTIAL_CONFLICT"
    );
    let mut args = json!({"action":"delete","index":1,"revision":result["revision"]});
    assert_eq!(
        mcp.call("manage_wifi", args.clone())["code"],
        "CONFIRMATION_REQUIRED"
    );
    args["confirmed"] = json!(true);
    mcp.ok("manage_wifi", args);
    let servers = mcp.ok("list_opds", json!({}));
    assert_eq!(servers["servers"][0]["url"], "https://books.example/opds");
    assert!(!servers.to_string().contains("test-secret"));
    let result = mcp.ok(
        "manage_opds",
        json!({"action":"update","index":0,"revision":servers["revision"],"name":"New name"}),
    );
    assert_eq!(result["servers"][0]["name"], "New name");
    assert_eq!(result["servers"][0]["headers"][0]["has_value"], true);
    {
        let state = reader.state.lock().unwrap();
        assert_eq!(state.servers[0]["password"], "opds-test-secret");
        assert_eq!(
            state.servers[0]["url"],
            "https://books.example/opds?token=query-test-secret"
        );
        assert_eq!(
            state.servers[0]["headers"][0]["value"],
            "header-test-secret"
        );
    }
    reader.state.lock().unwrap().lose_reply = true;
    let uncertain = mcp.call(
        "manage_opds",
        json!({"action":"update","index":0,"revision":result["revision"],
        "clear_password":true,"confirmed":true}),
    );
    assert_eq!(uncertain["state"], "unknown");
    assert!(!uncertain.to_string().contains("test-secret"));
    assert_eq!(
        reader.state.lock().unwrap().servers[0]["hasPassword"],
        false
    );
}

#[test]
fn verifies_dictionary_and_gallery_before_changing_modes() {
    let root = local();
    let reader = Reader::new();
    reader.state.lock().unwrap().model = "m5stack_paper_mono";
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let idx = root.path().join("uploads/sample.idx");
    let dict = root.path().join("uploads/sample.dict.dz");
    let ifo = root.path().join("uploads/sample.ifo");
    let syn = root.path().join("uploads/sample.syn");
    let definition = b"definition";
    let mut raw = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    raw.write_all(definition).unwrap();
    let chunk_length = raw.finish().unwrap().len() as u16;
    let mut extra = vec![b'R', b'A', 8, 0, 1, 0, 0, 128, 1, 0];
    extra.extend(chunk_length.to_le_bytes());
    let mut gzip = flate2::GzBuilder::new()
        .extra(extra)
        .write(Vec::new(), flate2::Compression::default());
    gzip.write_all(definition).unwrap();
    fs::write(&dict, gzip.finish().unwrap()).unwrap();
    fs::write(&syn, b"synonym\0\0\0\0\0").unwrap();
    fs::write(&idx, b"word\0\0\0\0\0\0\0\0\xff").unwrap();
    fs::write(
        &ifo,
        "StarDict's dict ifo file\nversion=3.0.0\nwordcount=1\nidxfilesize=13\n",
    )
    .unwrap();
    let args = json!({"dictionary_name":"Dictionary","idx_path":idx,"dict_path":dict,"ifo_path":ifo,"syn_path":syn,"activate_now":true});
    assert_eq!(
        mcp.call("install_dictionary", args.clone())["code"],
        "DICTIONARY_FORMAT"
    );
    assert!(
        !reader
            .state
            .lock()
            .unwrap()
            .folders
            .contains("/dictionaries")
    );
    fs::write(&idx, b"word\0\0\0\0\0\0\0\0\x0a").unwrap();
    let data = mcp.ok("install_dictionary", args.clone());
    assert_eq!(data["registered"], true);
    assert_eq!(data["activation"], "verified");
    assert_eq!(
        data["files"][3]["device_path"],
        "/dictionaries/Dictionary/sample.idx"
    );
    assert_eq!(
        mcp.call("install_dictionary", args)["code"],
        "TARGET_EXISTS"
    );

    let photos = [
        root.path().join("uploads/dark.png"),
        root.path().join("uploads/light.png"),
    ];
    for (i, path) in photos.iter().enumerate() {
        image::GrayImage::from_pixel(12, 18, image::Luma([if i == 0 { 0 } else { 255 }]))
            .save(path)
            .unwrap();
    }
    let mut args = json!({"gallery_paths":photos,"mode":"cover_custom"});
    let preview = mcp.ok("set_sleep_image", args.clone());
    assert_eq!(preview["fixed_image_blocks_gallery"], true);
    assert_eq!(preview["previews"].as_array().unwrap().len(), 2);
    assert_eq!(preview["previews"][0]["width"], 480);
    assert_eq!(preview["previews"][0]["height"], 800);
    assert!(!reader.state.lock().unwrap().folders.contains("/sleep"));
    args["preview"] = json!(false);
    assert_eq!(
        mcp.call("set_sleep_image", args.clone())["code"],
        "SLEEP_FIXED_HAS_PRIORITY"
    );
    args["deactivate_fixed"] = json!(true);
    let gallery = mcp.ok("set_sleep_image", args.clone());
    assert_eq!(gallery["mode_verified"], true);
    assert_eq!(gallery["pending_device_confirmation"], true);
    assert_eq!(
        fs::read(gallery["backup"]["local_path"].as_str().unwrap()).unwrap(),
        SLEEP
    );
    {
        let state = reader.state.lock().unwrap();
        assert_eq!(state.settings["sleepScreen"], 4);
        assert!(!state.files.contains_key("/sleep.bmp"));
        assert_eq!(
            state.files[gallery["fixed_image_backup_device_path"].as_str().unwrap()],
            SLEEP
        );
    }
    let retry = mcp.ok("set_sleep_image", args);
    assert!(
        retry["files"]
            .as_array()
            .unwrap()
            .iter()
            .all(|receipt| receipt["reused"] == true)
    );
}

#[test]
fn adapts_crossink_records_and_asset_priorities() {
    const PATH: &str = "/books/Story.epub";
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let cache_hash = PATH.bytes().fold(14_695_981_039_346_656_037u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211)
    });
    let crc = crc32fast::hash(PATH.as_bytes());
    let folder = format!("/.crosspoint/epub_{cache_hash}");
    let mut primary = crossink_slot(15, u32::MAX);
    primary[16] ^= 0x80;
    let backup = crossink_slot(16, 0);
    {
        let mut state = reader.state.lock().unwrap();
        state.crossink = true;
        state.deny_saved_data = true;
        for folder in [
            &folder[..],
            "/wallpapers",
            "/dictionaries",
            "/.dictionaries",
        ] {
            state.folders.insert(folder.to_owned());
        }
        state.files.insert(PATH.into(), BOOK.to_vec());
        state.files.insert(
            "/.crosspoint/recent.json".into(),
            serde_json::to_vec(&json!({"books":[{"path":PATH,"title":"Story","coverState":1}]}))
                .unwrap(),
        );
        state
            .files
            .insert(format!("{folder}/progress.bin"), primary);
        state
            .files
            .insert(format!("{folder}/progress.bin.bak"), backup);
        state.files.insert(
            format!("/.crosspoint/bookmarks/epub_{crc}.bin"),
            crossink_bookmark(PATH),
        );
        state.files.insert(
            format!("/.crosspoint/clippings/epub_{crc}.bin"),
            crossink_clipping(PATH),
        );
        state.files.insert(
            "/.crosspoint/state.json".into(),
            serde_json::to_vec(&json!({"preferredSleepFolderPath":"/wallpapers"})).unwrap(),
        );
    }
    assert_eq!(
        mcp.call("list_recent_books", json!({}))["code"],
        "ACCESS_DENIED"
    );
    reader.state.lock().unwrap().deny_saved_data = false;
    assert_eq!(
        mcp.ok("list_recent_books", json!({}))["books"][0]["device_path"],
        PATH
    );
    let progress = mcp.ok("get_reading_progress", json!({"device_path":PATH}));
    assert_eq!(progress["chapter_page_index"], 16);
    assert!(
        progress["source"]
            .as_str()
            .unwrap()
            .ends_with("progress.bin.bak")
    );
    // Sequence zero is newer than u32::MAX when both slots pass their CRC checks.
    reader.state.lock().unwrap().files.insert(
        format!("{folder}/progress.bin"),
        crossink_slot(15, u32::MAX),
    );
    assert_eq!(
        mcp.ok("get_reading_progress", json!({"device_path":PATH}))["chapter_page_index"],
        16
    );
    let bookmarks = mcp.ok("list_bookmarks", json!({"device_path":PATH}));
    assert_eq!(bookmarks["bookmarks"][0]["summary"], "CrossInk bookmark");
    let clippings = mcp.ok("export_clippings", json!({"device_path":PATH}));
    assert_eq!(clippings["clippings"][0]["text"], "CrossInk clipping");
    assert!(!clippings.to_string().contains("sync-secret"));
    let idx = root.path().join("uploads/test.idx");
    let dict = root.path().join("uploads/test.dict");
    fs::write(&idx, b"word\0\0\0\0\0\0\0\0\x04").unwrap();
    fs::write(&dict, b"word").unwrap();
    let installed = mcp.ok(
        "install_dictionary",
        json!({"dictionary_name":"Sample","idx_path":idx,
        "dict_path":dict,"activate_now":true}),
    );
    assert_eq!(installed["activation"], "select_on_device");
    assert_eq!(
        installed["files"][1]["device_path"],
        "/.dictionaries/Sample/test.idx"
    );
    let picture = root.path().join("uploads/ink.png");
    image::GrayImage::from_pixel(10, 15, image::Luma([0]))
        .save(&picture)
        .unwrap();
    let gallery = mcp.ok(
        "set_sleep_image",
        json!({"gallery_paths":[picture],"preview":false,"mode":"cover_custom"}),
    );
    assert_eq!(gallery["gallery_path"], "/wallpapers");
    assert_eq!(gallery["mode_verified"], true);
    let state = reader.state.lock().unwrap();
    assert_eq!(state.files["/sleep.bmp"], SLEEP);
    assert_eq!(state.settings["sleepScreen"], 5);
}

fn crossink_slot(page: u16, sequence: u32) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in [2u16, page, 20] {
        bytes.extend(value.to_le_bytes());
    }
    bytes.extend(45u32.to_le_bytes());
    bytes.extend([0xc5, 1]);
    bytes.extend(sequence.to_le_bytes());
    bytes.extend(crc32fast::hash(&bytes).to_le_bytes());
    bytes
}

fn crossink_bookmark(path: &str) -> Vec<u8> {
    let mut bytes = vec![5, 1, 0];
    for value in ["Story", "Author", path] {
        bytes.extend((value.len() as u32).to_le_bytes());
        bytes.extend(value.as_bytes());
    }
    bytes.extend(1u16.to_le_bytes());
    bytes.extend(0.25f32.to_le_bytes());
    bytes.extend(1_700_000_000u32.to_le_bytes());
    bytes.extend([0; 48]);
    bytes.extend(4u16.to_le_bytes());
    let mut summary = [0; 64];
    summary[..17].copy_from_slice(b"CrossInk bookmark");
    bytes.extend(summary);
    bytes
}

fn crossink_clipping(path: &str) -> Vec<u8> {
    let mut bytes = vec![7, 1, 0];
    for value in ["Story", "Author", path] {
        bytes.extend((value.len() as u32).to_le_bytes());
        bytes.extend(value.as_bytes());
    }
    bytes.extend(0u16.to_le_bytes()); // No deletion records.
    for field in [2u16, 3, 3, 8, 1, 3, 3, 4] {
        bytes.extend(field.to_le_bytes());
    }
    bytes.extend(1_700_000_000u32.to_le_bytes());
    bytes.extend(0u32.to_le_bytes()); // Layout signature.
    bytes.extend(u16::MAX.to_le_bytes()); // No table selection.
    bytes.extend(42u32.to_le_bytes());
    bytes.extend(64u32.to_le_bytes());
    bytes.extend(11u32.to_le_bytes());
    bytes.extend(b"sync-secret");
    bytes.push(1);
    bytes.extend([0; 48]);
    bytes.extend(17u16.to_le_bytes());
    bytes.extend(b"CrossInk clipping");
    bytes
}

#[test]
fn reads_rc_sessions_and_exports_saved_vocabulary() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let lookup = json!({
        "v":1,"id":"a".repeat(32),"timestamp":1_768_377_590u32,"word":"reading","headword":"read",
        "definition":"look at\nwritten words","definition_truncated":false,"title":"Example","author":"Author",
        "series":"","series_index":null,"chapter":"Start","page":3,"spine":1,"start_offset":75
    });
    {
        let mut state = reader.state.lock().unwrap();
        state.model = "eego_a4";
        state.version = "2.1.0-rc+ee5e25e";
        state.settings["vocabularyHistoryEnabled"] = json!(0);
        state.settings["sideButtonFollowOrientation"] = json!(0);
        // 2026-01-01 15:59:50 UTC is 23:59:50 at the recorded offset.
        let first = json!({"doc":"b".repeat(32),"start":1767283190,"secs":30,"tz":480,
            "from":12,"to":34,"title":"Example","path":"/books/First.txt"});
        let second = json!({"doc":"c".repeat(32),"start":1767369600,"secs":60,"tz":480,
            "from":40,"to":50,"title":"Another"});
        let log = format!("{first}\n{{invalid}}\n{second}\n{{\"start\":");
        state.files.insert(
            "/.crosspoint/reading_sessions.jsonl".into(),
            log.into_bytes(),
        );
        state
            .files
            .insert("/Vocabulary.txt".into(), format!("{lookup}\n").into_bytes());
    }

    let caps = mcp.ok("get_capabilities", json!({}));
    assert!(
        caps["tools"]
            .as_array()
            .unwrap()
            .contains(&json!("epaper_export_vocabulary"))
    );
    let history = mcp.ok("get_reading_history", json!({"limit":1}));
    assert_eq!(history["session_count"], 2);
    assert_eq!(history["sessions"][0]["title"], "Another");
    assert_eq!(history["next_offset"], 1);
    assert_eq!(history["invalid_lines"], 1);
    assert_eq!(history["incomplete_tail"], true);
    assert!(!history.to_string().contains(&"b".repeat(32)));
    let stats = mcp.ok(
        "get_reading_stats",
        json!({
            "device_path":"/books/First.txt","start_date":"2026-01-02","end_date":"2026-01-02"
        }),
    );
    assert_eq!(
        stats["daily"],
        json!([{"date":"2026-01-02","active_seconds":20}])
    );
    assert_eq!(stats["active_seconds"], 20);
    assert_eq!(
        mcp.call("get_reading_stats", json!({"start_date":"2026-02-30"}))["code"],
        "INVALID_DATE_RANGE"
    );
    let exported = mcp.ok(
        "export_vocabulary",
        json!({"word":"READ","format":"tsv","output_name":"words.tsv"}),
    );
    assert_eq!(exported["lookups"][0], lookup);
    assert_eq!(
        fs::read_to_string(root.path().join("exports/words.tsv")).unwrap(),
        "reading\tlook at written words\n"
    );
    let changed = mcp.ok(
        "update_settings",
        json!({
            "values":{"vocabularyHistoryEnabled":true,"sideButtonFollowOrientation":true},
            "baseline":{"vocabularyHistoryEnabled":false}
        }),
    );
    assert_eq!(
        changed["changes"]["vocabularyHistoryEnabled"]["current"],
        true
    );
    {
        let mut state = reader.state.lock().unwrap();
        state.files.insert(
            "/.crosspoint/settings.json".into(),
            br#"{"language":"EN","fontFamily":1,"fontSize":16}"#.to_vec(),
        );
        for size in [8, 10] {
            state
                .files
                .insert(format!("/.fonts/Fixture/fixture_{size}.cpfont"), vec![1]);
        }
    }
    let ui_font = json!({"values":{"uiFontFamilyName":"Fixture"}});
    let result = mcp.call("update_system_settings_file", ui_font.clone());
    assert_eq!(result["code"], "SETTINGS_VALUE_UNSUPPORTED");
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("sizes [12] pt")
    );
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert("/.fonts/Fixture/fixture_12.cpfont".into(), vec![1]);
    let font = mcp.ok("update_system_settings_file", ui_font);
    assert_eq!(font["changes"]["uiFontFamilyName"]["requested"], "Fixture");
    reader.state.lock().unwrap().version = "2.1.0-rc+0123456";
    assert_eq!(mcp.ok("get_reading_history", json!({}))["session_count"], 2);
    reader.state.lock().unwrap().version = "3.0.0";
    assert_eq!(
        mcp.call("get_reading_history", json!({}))["code"],
        "READING_DATA_UNSUPPORTED"
    );
}

#[test]
fn installs_and_applies_a_ui_font_on_crosspoint_21_x4_pro() {
    let root = local();
    let reader = Reader::new();
    let path = "/.crosspoint/settings.json";
    let original = br#"{"fontFamily":1,"fontSize":16,"language":"EN","unrelated":true}"#;
    {
        let mut state = reader.state.lock().unwrap();
        state.model = "xteink_x4_pro";
        state.version = "2.1.0-rc+ee5e25e";
        state.vector_fonts = Some(true);
        state.settings_to_persist = Some(original.to_vec());
        for size in [12, 14, 16, 18] {
            state
                .files
                .insert(format!("/.fonts/Fixture/Fixture_{size}.cpfont"), vec![size]);
        }
    }
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let caps = mcp.ok("get_capabilities", json!({}));
    let tools = caps["tools"].as_array().unwrap();
    assert!(tools.contains(&json!("epaper_install_font")));
    assert!(tools.contains(&json!("epaper_update_system_settings_file")));
    assert!(tools.contains(&json!("epaper_set_sleep_overlay")));
    assert!(tools.contains(&json!("epaper_stage_firmware_update")));
    assert_eq!(caps["firmware_versions"], json!(["2.0.0", "2.1.0rc03"]));
    assert_eq!(caps["panel_size"], json!({"width":480,"height":800}));

    let values = json!({"uiFontFamilyName":"Fixture","language":"DE","keyboardLayouts":5});
    let result = mcp.call("update_system_settings_file", json!({"values":values}));
    assert_eq!(result["code"], "SETTINGS_VALUE_UNSUPPORTED");
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("sizes [8, 10] pt")
    );
    let args =
        json!({"local_path":fixture(root.path()),"font_family_name":"Fixture","sizes":[8,10]});
    let uploaded = mcp.ok("install_font", args.clone());
    let installed = uploaded["files"].as_array().unwrap();
    assert_eq!(installed.len(), 2);
    for (file, size) in installed.iter().zip([8, 10]) {
        assert_eq!(
            file["path"],
            format!("/.fonts/Fixture/Fixture_{size}.cpfont")
        );
        assert_eq!(file["size_pt"], size);
    }
    assert_eq!(
        reader.state.lock().unwrap().files["/.fonts/Fixture/Fixture_12.cpfont"],
        [12]
    );
    assert_eq!(mcp.call("install_font", args)["code"], "TARGET_EXISTS");

    assert_eq!(
        mcp.call(
            "update_system_settings_file",
            json!({"values":{"frontButtonBack":1}})
        )["code"],
        "SETTINGS_KEY_UNSUPPORTED"
    );
    let preview = mcp.ok("update_system_settings_file", json!({"values":values}));
    assert_eq!(
        preview["changes"]["uiFontFamilyName"]["requested"],
        "Fixture"
    );
    assert_eq!(preview["settings_file_exists"], false);
    {
        let state = reader.state.lock().unwrap();
        assert!(!state.files.contains_key(path));
        assert!(state.writes.is_empty());
    }
    assert_eq!(
        mcp.call(
            "update_system_settings_file",
            json!({"values":values,"preview":false,"base_sha256":preview["base_sha256"]})
        )["code"],
        "CONFIRMATION_REQUIRED"
    );
    assert!(reader.state.lock().unwrap().writes.is_empty());
    let applied = mcp.ok(
        "update_system_settings_file",
        json!({"values":values,"preview":false,"confirmed":true,"base_sha256":preview["base_sha256"]}),
    );
    assert_eq!(applied["verified"], true);
    assert_eq!(applied["pending_reboot"], true);
    assert_eq!(applied["settings_file_initialized"], true);
    assert_eq!(applied["changes"]["language"]["previous"], "EN");
    assert_eq!(applied["changes"]["language"]["requested"], "DE");
    assert_eq!(reader.state.lock().unwrap().writes, ["{}"]);
    let saved: Value = serde_json::from_slice(&reader.state.lock().unwrap().files[path]).unwrap();
    assert_eq!(
        saved,
        json!({"fontFamily":1,"fontSize":16,"language":"DE","keyboardLayouts":5,"unrelated":true,"uiFontFamilyName":"Fixture"})
    );
    let backup = applied["backup_id"].as_str().unwrap();
    assert_eq!(
        fs::read(root.path().join(format!("exports/settings-{backup}.json"))).unwrap(),
        original
    );
    reader.state.lock().unwrap().uptime = 2;
    let restore = mcp.ok("update_system_settings_file", json!({"backup_id":backup}));
    assert_eq!(
        restore["changes"]["uiFontFamilyName"]["previous"],
        "Fixture"
    );
    assert!(restore["changes"]["uiFontFamilyName"]["requested"].is_null());
}

#[test]
fn checks_firmware_and_saved_settings_before_enabling_newer_font_tools() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let path = "/.crosspoint/settings.json";
    let settings = br#"{"fontFamily":1,"fontSize":16}"#;
    {
        let mut state = reader.state.lock().unwrap();
        state.model = "onepage";
        state.version = "2.1.1";
        state.vector_fonts = Some(true);
        state
            .files
            .insert(path.into(), br#"{"fontFamily":"unexpected"}"#.to_vec());
        state
            .files
            .insert("/.fonts/Fixture/Fixture.ttf".into(), vec![1]);
    }
    let has_tool = |caps: &Value, tool| caps["tools"].as_array().unwrap().contains(&json!(tool));
    let patch = json!({"values":{"uiFontFamilyName":"Fixture"}});
    let caps = mcp.ok("get_capabilities", json!({}));
    assert!(has_tool(&caps, "epaper_install_font"));
    assert!(!has_tool(&caps, "epaper_update_system_settings_file"));
    assert_eq!(
        mcp.call("update_system_settings_file", patch.clone())["code"],
        "SETTINGS_FILE_FORMAT"
    );
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert(path.into(), settings.to_vec());
    let caps = mcp.ok("get_capabilities", json!({}));
    assert!(has_tool(&caps, "epaper_update_system_settings_file"));
    mcp.ok("update_system_settings_file", patch.clone());
    let values = json!({"language":"DE","keyboardLayouts":5});
    let preview = mcp.ok("update_system_settings_file", json!({"values":values}));
    assert_eq!(preview["changes"]["language"]["requested"], "DE");
    assert_eq!(preview["changes"]["keyboardLayouts"]["requested"], 5);
    let applied = mcp.ok(
        "update_system_settings_file",
        json!({
            "values":values,"preview":false,"confirmed":true,"base_sha256":preview["base_sha256"]
        }),
    );
    assert_eq!(applied["verified"], true);
    let state = reader.state.lock().unwrap();
    let saved: Value = serde_json::from_slice(&state.files[path]).unwrap();
    assert_eq!(
        saved,
        json!({"fontFamily":1,"fontSize":16,"language":"DE","keyboardLayouts":5})
    );
    drop(state);
    reader.state.lock().unwrap().vector_fonts = Some(false);
    let result = mcp.call("update_system_settings_file", patch.clone());
    assert_eq!(result["code"], "SETTINGS_VALUE_UNSUPPORTED");
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("vector UI font support")
    );
    let result = mcp.call(
        "update_system_settings_file",
        json!({"values":{"uiFontFamilyName":"Missing"}}),
    );
    assert_eq!(result["code"], "SETTINGS_VALUE_UNSUPPORTED");
    assert!(
        result["message"]
            .as_str()
            .unwrap()
            .contains("not installed")
    );
    reader.state.lock().unwrap().crossink = true;
    let caps = mcp.ok("get_capabilities", json!({}));
    assert!(!has_tool(&caps, "epaper_install_font"));
    assert!(!has_tool(&caps, "epaper_update_system_settings_file"));
    assert_eq!(
        mcp.call("update_system_settings_file", patch)["code"],
        "SETTINGS_FILE_UNSUPPORTED"
    );
}

#[test]
fn backs_up_and_restores_system_settings_with_a_restart_boundary() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let path = "/.crosspoint/settings.json";
    let original = json!({
        "language":"EN","frontButtonBack":0,"frontButtonConfirm":1,"frontButtonLeft":2,"frontButtonRight":3,
        "unknownFirmwareKey":{"opaque":"sdk-test-private-value"}
    });
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert(path.into(), original.to_string().into_bytes());
    let mut args = json!({"values":{"language":"FR","frontButtonBack":1,"frontButtonConfirm":0,"keyboardLayouts":3}});
    let preview = mcp.ok("update_system_settings_file", args.clone());
    assert_eq!(preview["changes"]["language"]["requested"], "FR");
    assert!(!preview.to_string().contains("sdk-test-private-value"));
    assert!(
        fs::read_dir(root.path().join("exports"))
            .unwrap()
            .next()
            .is_none()
    );
    assert_eq!(
        mcp.call(
            "update_system_settings_file",
            json!({"values":{"frontButtonBack":1}})
        )["code"],
        "INVALID_BUTTON_MAPPING"
    );
    assert_eq!(
        mcp.call(
            "update_system_settings_file",
            json!({"values":{"keyboardLayouts":512}})
        )["code"],
        "SETTINGS_VALUE_UNSUPPORTED"
    );
    args["preview"] = json!(false);
    args["confirmed"] = json!(true);
    args["base_sha256"] = json!("0".repeat(64));
    assert_eq!(
        mcp.call("update_system_settings_file", args.clone())["code"],
        "SETTINGS_FILE_CONFLICT"
    );
    args["base_sha256"] = preview["base_sha256"].clone();
    let applied = mcp.ok("update_system_settings_file", args);
    assert_eq!(applied["verified"], true);
    assert_eq!(applied["pending_reboot"], true);
    assert_eq!(
        mcp.ok("get_status", json!({}))["settings_reboot_pending"],
        true
    );
    {
        let state = reader.state.lock().unwrap();
        let saved: Value = serde_json::from_slice(&state.files[path]).unwrap();
        assert_eq!(saved["language"], "FR");
        assert_eq!(saved["unknownFirmwareKey"], original["unknownFirmwareKey"]);
    }
    let backup = applied["backup_id"].as_str().unwrap();
    let backup_path = root.path().join(format!("exports/settings-{backup}.json"));
    assert_eq!(
        fs::read_to_string(backup_path).unwrap(),
        original.to_string()
    );
    drop(mcp);
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let result = mcp.call("update_settings", json!({"values":{"screenInverted":true}}));
    assert_eq!(result["code"], "SETTINGS_REBOOT_PENDING");
    assert!(reader.state.lock().unwrap().writes.is_empty());
    reader.state.lock().unwrap().uptime = 2;
    let lock = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(root.path().join(format!("state/settings-{DEVICE}.lock")))
        .unwrap();
    lock.try_lock().unwrap();
    assert_eq!(
        mcp.call("update_settings", json!({"values":{"screenInverted":true}}))["code"],
        "SETTINGS_BUSY"
    );
    drop(lock);
    let mut args = json!({"backup_id":backup});
    let restore = mcp.ok("update_system_settings_file", args.clone());
    assert_eq!(restore["pending_reboot"], false);
    assert_eq!(restore["changes"]["language"]["requested"], "EN");
    args["preview"] = json!(false);
    args["confirmed"] = json!(true);
    args["base_sha256"] = restore["base_sha256"].clone();
    assert_eq!(
        mcp.ok("update_system_settings_file", args)["verified"],
        true
    );
    let state = reader.state.lock().unwrap();
    let restored: Value = serde_json::from_slice(&state.files[path]).unwrap();
    assert_eq!(restored, original);
}

#[test]
fn installs_a_verified_alpha_overlay_and_keeps_the_original_backup() {
    let root = local();
    let reader = Reader::new();
    reader.state.lock().unwrap().model = "eego_a4";
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let source = root.path().join("uploads/overlay.png");
    let fixture = image::RgbaImage::from_fn(20, 30, |x, _| {
        image::Rgba(if x < 10 {
            [255, 0, 0, 0]
        } else {
            [0, 0, 0, 128]
        })
    });
    fixture.save(&source).unwrap();
    reader
        .state
        .lock()
        .unwrap()
        .files
        .insert("/sleep-overlay.bmp".into(), SLEEP.to_vec());
    let mut args = json!({"local_path":source,"mode":"cover_transparent"});
    let preview = mcp.ok("set_sleep_overlay", args.clone());
    assert_eq!(preview["device_image"]["bits_per_pixel"], 32);
    assert_eq!(preview["device_image"]["width"], 552);
    assert_eq!(preview["device_image"]["height"], 768);
    assert_eq!(preview["file_verified"], false);
    assert_eq!(
        reader.state.lock().unwrap().files["/sleep-overlay.bmp"],
        SLEEP
    );
    args["preview"] = json!(false);
    assert_eq!(
        mcp.call("set_sleep_overlay", args.clone())["code"],
        "TARGET_EXISTS"
    );
    args["replace"] = json!(true);
    let applied = mcp.ok("set_sleep_overlay", args);
    assert_eq!(applied["file_verified"], true);
    assert_eq!(applied["mode_verified"], true);
    assert_eq!(applied["pending_device_confirmation"], true);
    let state = reader.state.lock().unwrap();
    assert_eq!(state.settings["sleepScreen"], 8);
    let bmp = &state.files["/sleep-overlay.bmp"];
    assert_eq!(&bmp[18..22], &552u32.to_le_bytes());
    assert_eq!(&bmp[22..26], &768u32.to_le_bytes());
    assert_eq!(&bmp[28..30], &32u16.to_le_bytes());
    assert_eq!(bmp[57], 0);
    assert_eq!(bmp[54 + 500 * 4 + 3], 128);
    let backups: Vec<_> = fs::read_dir(root.path().join("exports"))
        .unwrap()
        .filter_map(|entry| entry.ok())
        .filter(|entry| {
            entry
                .file_name()
                .to_string_lossy()
                .starts_with("overlay-backup-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read(backups[0].path()).unwrap(), SLEEP);
}

#[test]
fn checks_published_firmware_before_staging() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let source = root.path().join("uploads/update.bin");
    fs::write(&source, b"\xe9test image").unwrap();
    let mut args = json!({"local_path":source,"target_version":"2.1.0rc"});
    assert_eq!(
        mcp.call("stage_firmware_update", args.clone())["code"],
        "FIRMWARE_CHECKSUM_MISMATCH"
    );
    args["target_version"] = json!("crossink-v2.0.0");
    assert_eq!(
        mcp.call("stage_firmware_update", args.clone())["code"],
        "FIRMWARE_UNSUPPORTED"
    );
    assert!(!reader.state.lock().unwrap().folders.contains("/firmware"));

    // Optionally exercise a real release asset without keeping a binary fixture in the repository.
    let Some(release) = std::env::var_os("CROSSPOINT_TEST_RC_IMAGE") else {
        return;
    };
    fs::copy(release, &source).unwrap();
    args["target_version"] = json!("2.1.0rc");
    let preview = mcp.ok("stage_firmware_update", args.clone());
    let version = preview["target_version"].as_str().unwrap();
    assert!(matches!(
        (version, preview["bytes"].as_u64()),
        ("2.1.0rc", Some(5_691_680)) | ("2.1.0rc03", Some(5_418_704))
    ));
    assert_eq!(preview["staged"], false);
    assert!(!reader.state.lock().unwrap().folders.contains("/firmware"));
    args["preview"] = json!(false);
    assert_eq!(
        mcp.call("stage_firmware_update", args.clone())["code"],
        "CONFIRMATION_REQUIRED"
    );
    args["confirmed"] = json!(true);
    let staged = mcp.ok("stage_firmware_update", args.clone());
    assert_eq!(staged["staged"], true);
    assert_eq!(staged["receipt"]["verified"], true);
    assert_eq!(staged["pending_device_confirmation"], true);
    assert_eq!(
        mcp.ok("stage_firmware_update", args.clone())["receipt"]["reused"],
        true
    );
    let path = staged["device_path"].as_str().unwrap();
    reader.state.lock().unwrap().files.get_mut(path).unwrap()[4] ^= 1;
    assert_eq!(
        mcp.call("stage_firmware_update", args)["code"],
        "TARGET_EXISTS"
    );
    reader.state.lock().unwrap().model = "xteink_x4_pro";
    let args = json!({"local_path":source,"target_version":"2.1.0rc"});
    assert_eq!(
        mcp.call("stage_firmware_update", args)["code"],
        "FIRMWARE_CHECKSUM_MISMATCH"
    );
    if let Some(release) = std::env::var_os("CROSSPOINT_TEST_X4PRO_RC_IMAGE") {
        fs::copy(release, &source).unwrap();
        let args = json!({"local_path":source,"target_version":"2.1.0rc03"});
        let preview = mcp.ok("stage_firmware_update", args);
        assert_eq!(
            preview["device_path"],
            "/firmware/crosspoint-2.1.0rc03-x4pro.bin"
        );
        assert_eq!(preview["bytes"], 5_322_512);
        assert_eq!(preview["staged"], false);
        reader.state.lock().unwrap().model = "onepage";
        assert_eq!(
            mcp.call(
                "stage_firmware_update",
                json!({"local_path":source,"target_version":"2.1.0rc03"})
            )["code"],
            "FIRMWARE_CHECKSUM_MISMATCH"
        );
    }
}

#[test]
fn reads_checksummed_crossink_totals_and_daily_snapshots() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let file = |sequence: u32, seconds: u32| {
        let mut data = vec![0; 175];
        data[0] = 4;
        data[1..5].copy_from_slice(&2u32.to_le_bytes());
        data[5..9].copy_from_slice(&seconds.to_le_bytes());
        data[159..].fill(0xde);
        data.extend(sequence.to_le_bytes());
        data.extend(crc32fast::hash(&data).to_le_bytes());
        data
    };
    let day = 0u32;
    let monthly = |generation: u32, seconds: u32| {
        let mut data = vec![0u8; 260];
        data[..4].copy_from_slice(b"\x02DR\0");
        data[4..8].copy_from_slice(&day.to_le_bytes());
        data[8..12].copy_from_slice(&generation.to_le_bytes());
        data[12..16].copy_from_slice(&seconds.to_le_bytes());
        let checksum = data.iter().fold(2_166_136_261u32, |hash, &b| {
            (hash ^ u32::from(b)).wrapping_mul(16_777_619)
        });
        data.extend(checksum.to_le_bytes());
        data
    };
    let origin = "crossink-0123456789ab";
    let daily = format!("/.crosspoint/daily_reading_{origin}");
    let primary = format!("/.crosspoint/global_stats_{origin}.bin");
    let backup = format!("{primary}.bak");
    {
        let mut state = reader.state.lock().unwrap();
        state.crossink = true;
        let mut corrupt = file(3, 130);
        corrupt[12] ^= 1;
        state.files.insert(primary.clone(), corrupt);
        state.files.insert(backup, file(2, 120));
        state.folders.insert(daily.clone());
        state
            .files
            .insert(format!("{daily}/2000-01.a.bin"), monthly(1, 15));
        state
            .files
            .insert(format!("{daily}/2000-01.b.bin"), monthly(2, 20));
        let path = "/books/Stats.epub";
        state.files.insert(path.into(), vec![]);
        let hash = path.bytes().fold(14_695_981_039_346_656_037u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(1_099_511_628_211)
        });
        let dir = format!("/.crosspoint/epub_{hash}");
        state.folders.insert(dir.clone());
        let mut book = vec![0; 91];
        book[0] = 7;
        book[1..3].copy_from_slice(&3u16.to_le_bytes());
        book[3..7].copy_from_slice(&70u32.to_le_bytes());
        book[11] = 1;
        state
            .files
            .insert(format!("{dir}/stats_v7_{origin}.bin"), book);
    }
    let stats = mcp.ok("get_reading_stats", json!({}));
    assert_eq!(stats["session_count"], 2);
    assert_eq!(stats["active_seconds"], 120);
    assert_eq!(stats["recovery_slot"], true);
    assert_eq!(stats["checksum_verified"], true);
    assert!(!stats.to_string().contains(origin));
    let stats = mcp.ok(
        "get_reading_stats",
        json!({"device_path":"/books/stats.epub"}),
    );
    assert_eq!(stats["completed"], true);
    assert_eq!(stats["active_seconds"], 70);
    assert_eq!(stats["device_path"], "/books/Stats.epub");
    let stats = mcp.ok(
        "get_reading_stats",
        json!({"start_date":"2000-01-01","end_date":"2000-01-01"}),
    );
    assert_eq!(
        stats["daily"],
        json!([{"date":"2000-01-01","active_seconds":20}])
    );
    reader.state.lock().unwrap().files.insert(
        "/.crosspoint/global_stats_crossink-abcdef012345.bin".into(),
        file(4, 999),
    );
    assert_eq!(
        mcp.call("get_reading_stats", json!({}))["code"],
        "STATS_ORIGIN_AMBIGUOUS"
    );
}

fn epub_fixture(signed: bool) -> Vec<u8> {
    use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    let mut write = |path: &str, bytes: &[u8], compression| {
        zip.start_file(
            path,
            SimpleFileOptions::default().compression_method(compression),
        )
        .unwrap();
        zip.write_all(bytes).unwrap();
    };
    write(
        "mimetype",
        b"application/epub+zip",
        CompressionMethod::Stored,
    );
    let entries = [
        ("META-INF/container.xml", br#"<container xmlns="urn:oasis:names:tc:opendocument:xmlns:container" version="1.0"><rootfiles><rootfile full-path="EPUB/book.opf" media-type="application/oebps-package+xml"/></rootfiles></container>"#.as_slice()),
        ("EPUB/book.opf", br#"<opf:package xmlns:opf="http://www.idpf.org/2007/opf" xmlns:dc="http://purl.org/dc/elements/1.1/" unique-identifier="book-id" version="3.0"><opf:metadata><dc:identifier id="book-id">urn:uuid:fixture</dc:identifier><dc:title>Test title</dc:title></opf:metadata><opf:manifest>
<opf:item href="art/My%20Cover.png" id="cover" media-type="image/png" properties="cover-image"/>
<opf:item id="legacy-image" href="art/My%20Cover.jpg" media-type="image/jpeg"/>
<opf:item id="font" media-type="font/otf" href="fonts/font.dat"/>
<opf:item id="content" href="text/chapter.xhtml" media-type="application/xhtml+xml" properties="svg scripted"/>
<opf:item id="css" href="css/book.css" media-type="text/css"/>
<opf:item id="toc" href="toc.ncx" media-type="application/x-dtbncx+xml"/>
</opf:manifest><opf:spine toc="toc"><opf:itemref idref="content"/></opf:spine></opf:package>"#.as_slice()),
        ("EPUB/text/chapter.xhtml", br#"<?xml version="1.0" encoding="UTF-8"?><html xmlns="http://www.w3.org/1999/xhtml" xmlns:xlink="http://www.w3.org/1999/xlink"><head><title>Chapter</title><link href="../css/book.css" rel="stylesheet"/><style>@font-face { font-family: sample; src:url(data:font/otf;base64,AAA) }</style></head><body><!-- discard this comment -->
<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 600 600" aria-label="Book cover"><image xlink:href="../art/My%20Cover.png"/></svg>
<img src="../art/My%20Cover.png?key=1&amp;keep=2#cover" alt="Image" width="600" height="600"/>
<p>My Cover.png is part of the book text.</p>
</body></html>"#.as_slice()),
        ("EPUB/css/book.css", b"@font-face{font-family: sample;src:url(../fonts/font.dat)} body{background-image:url('../art/My%20Cover.png')} .remote{background-image:url(https://example.org/My%20Cover.png)}".as_slice()),
        ("EPUB/toc.ncx", br#"<ncx><head><meta name="dtb:uid" content="old-id"/></head><navMap/></ncx>"#.as_slice()),
        ("EPUB/fonts/font.dat", b"embedded font bytes".as_slice()),
        ("META-INF/encryption.xml", br#"<encryption xmlns="urn:oasis:names:tc:opendocument:xmlns:container" xmlns:e="http://www.w3.org/2001/04/xmlenc#"><e:EncryptedData><e:CipherData><e:CipherReference URI="EPUB/fonts/font.dat"/></e:CipherData></e:EncryptedData></encryption>"#.as_slice()),
        ("EPUB/art/My Cover.jpg", b"unsupported image bytes".as_slice()),
    ];
    for (name, bytes) in entries {
        write(name, bytes, CompressionMethod::Deflated);
    }
    if signed {
        write(
            "META-INF/signatures.xml",
            b"<signatures/>",
            CompressionMethod::Deflated,
        );
    }
    let pixels = image::RgbaImage::from_fn(720, 720, |x, _| {
        if x < 350 {
            image::Rgba([255, 0, 0, 255])
        } else {
            image::Rgba([0, 0, 255, 0])
        }
    });
    let mut image_data = Cursor::new(Vec::new());
    pixels
        .write_to(&mut image_data, image::ImageFormat::Png)
        .unwrap();
    write(
        "EPUB/art/My Cover.png",
        &image_data.into_inner(),
        CompressionMethod::Deflated,
    );
    zip.finish().unwrap().into_inner()
}

#[test]
fn optimizes_epub_on_upload_and_preserves_original_when_disabled() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let source = root.path().join("uploads/Fixture.epub");
    let original = epub_fixture(false);
    fs::write(&source, &original).unwrap();
    let result = mcp.call("upload_ebook", json!({"local_path":source}));
    assert_eq!(result["state"], "completed", "{result}");
    let data = &result["data"];
    assert_eq!(data["checksum_verified"], true);
    let report = &data["epub_optimization"];
    assert_eq!(report["state"], "optimized");
    assert_eq!(report["profile"], "X3");
    assert_eq!(report["images_converted"], 1);
    assert_eq!(report["images_preserved"], 1);
    assert_eq!(report["embedded_fonts_removed"], 1);
    assert_eq!(report["original_bytes"], original.len());
    assert_eq!(fs::read(&source).unwrap(), original);

    let uploaded = reader.state.lock().unwrap().files["/books/Fixture.epub"].clone();
    use sha2::{Digest, Sha256};
    assert_eq!(data["total_bytes"], uploaded.len());
    assert_eq!(result["sha256"], format!("{:x}", Sha256::digest(&uploaded)));
    assert_eq!(
        report["original_sha256"],
        format!("{:x}", Sha256::digest(&original))
    );
    let mut archive = zip::ZipArchive::new(Cursor::new(uploaded)).unwrap();
    {
        let mut mime = archive.by_index(0).unwrap();
        assert_eq!(mime.name().unwrap(), "mimetype");
        assert_eq!(mime.compression(), zip::CompressionMethod::Stored);
        let mut contents = String::new();
        mime.read_to_string(&mut contents).unwrap();
        assert_eq!(contents, "application/epub+zip");
    }
    for name in [
        "META-INF/encryption.xml",
        "EPUB/fonts/font.dat",
        "EPUB/art/My Cover.png",
    ] {
        assert!(archive.by_name(name).is_err(), "{name}");
    }
    let mut read = |path| {
        let mut bytes = Vec::new();
        archive
            .by_name(path)
            .unwrap()
            .read_to_end(&mut bytes)
            .unwrap();
        bytes
    };
    let jpg = read("EPUB/art/My Cover-optimized-1.jpg");
    assert_eq!(read("EPUB/art/My Cover.jpg"), b"unsupported image bytes");
    let rendered = image::load_from_memory_with_format(&jpg, image::ImageFormat::Jpeg).unwrap();
    assert_eq!(rendered.color(), image::ColorType::L8);
    let rendered = rendered.into_luma8();
    assert_eq!(rendered.dimensions(), (528, 528));
    assert!((74..=78).contains(&rendered.get_pixel(150, 100).0[0]));
    assert_eq!(rendered.get_pixel(450, 100).0[0], 255);

    let opf = String::from_utf8(read("EPUB/book.opf")).unwrap();
    let opf = roxmltree::Document::parse(&opf).unwrap();
    let cover = opf
        .descendants()
        .find(|n| n.attribute("id") == Some("cover"))
        .unwrap();
    assert_eq!(cover.attribute("media-type"), Some("image/jpeg"));
    assert_eq!(
        cover.attribute("href"),
        Some("art/My%20Cover-optimized-1.jpg")
    );
    assert!(
        opf.descendants()
            .any(|n| n.attribute("content") == Some("cover"))
    );
    let chapter = opf
        .descendants()
        .find(|n| n.attribute("id") == Some("content"))
        .unwrap();
    assert_eq!(chapter.attribute("properties"), Some("scripted"));
    let xhtml = String::from_utf8(read("EPUB/text/chapter.xhtml")).unwrap();
    let content = roxmltree::Document::parse(&xhtml).unwrap();
    let images: Vec<_> = content
        .descendants()
        .filter(|n| n.has_tag_name(("http://www.w3.org/1999/xhtml", "img")))
        .collect();
    assert_eq!(images.len(), 2);
    assert_eq!(images[0].attribute("alt"), Some("Book cover"));
    assert_eq!(
        images[1].attribute("src"),
        Some("../art/My%20Cover-optimized-1.jpg?key=1&keep=2#cover")
    );
    assert!(images[1].attribute("width").is_none());
    assert!(!xhtml.contains("discard this comment"));
    assert!(!xhtml.contains("@font-face"));
    assert!(xhtml.contains("My Cover.png is part of the book text."));
    let css = String::from_utf8(read("EPUB/css/book.css")).unwrap();
    assert!(css.contains("My%20Cover-optimized-1.jpg"));
    assert!(css.contains("https://example.org/My%20Cover.png"));
    assert!(!css.contains("@font-face"));
    assert!(
        String::from_utf8(read("EPUB/toc.ncx"))
            .unwrap()
            .contains("urn:uuid:fixture")
    );

    let unchanged = mcp.ok(
        "upload_ebook",
        json!({"local_path":source,"target_subdir":"raw","optimize_epub":false}),
    );
    assert_eq!(unchanged["epub_optimization"]["state"], "disabled");
    assert_eq!(
        reader.state.lock().unwrap().files["/books/raw/Fixture.epub"],
        original
    );

    reader.state.lock().unwrap().model = "X4";
    let x4 = mcp.ok(
        "upload_ebook",
        json!({"local_path":source,"target_subdir":"x4"}),
    );
    assert_eq!(x4["epub_optimization"]["profile"], "X4");
    assert_eq!(x4["epub_optimization"]["max_image_width"], 480);
    let uploaded = reader.state.lock().unwrap().files["/books/x4/Fixture.epub"].clone();
    let mut archive = zip::ZipArchive::new(Cursor::new(uploaded)).unwrap();
    let mut jpeg = Vec::new();
    archive
        .by_name("EPUB/art/My Cover-optimized-1.jpg")
        .unwrap()
        .read_to_end(&mut jpeg)
        .unwrap();
    assert_eq!(image::load_from_memory(&jpeg).unwrap().width(), 480);

    {
        let mut state = reader.state.lock().unwrap();
        state.model = "xteink_x4_pro";
        state.embedded_fonts = true;
    }
    let kept = mcp.ok(
        "upload_ebook",
        json!({"local_path":source,"target_subdir":"embedded"}),
    );
    assert_eq!(kept["epub_optimization"]["embedded_fonts_removed"], 0);
    assert_eq!(kept["epub_optimization"]["images_converted"], 1);
    assert_eq!(kept["checksum_verified"], true);
    let bytes = reader.state.lock().unwrap().files["/books/embedded/Fixture.epub"].clone();
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut read = |name| {
        let mut file = String::new();
        archive
            .by_name(name)
            .unwrap()
            .read_to_string(&mut file)
            .unwrap();
        file
    };
    assert_eq!(read("EPUB/fonts/font.dat"), "embedded font bytes");
    assert!(read("EPUB/book.opf").contains("fonts/font.dat"));
    assert!(read("META-INF/encryption.xml").contains("fonts/font.dat"));
    let css = read("EPUB/css/book.css");
    assert!(css.contains("@font-face"));
    assert!(css.contains("My%20Cover-optimized-1.jpg"));
}

#[test]
fn capabilities_require_identity_for_writes_and_accept_explicit_panel_size() {
    let root = local();
    let reader = Reader::new();
    {
        let mut state = reader.state.lock().unwrap();
        state.model = "custom_crosspoint_board";
        state.version = "2.1.0-rc+1234567";
        state.reports_identity = false;
    }
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let caps = mcp.ok("get_capabilities", json!({}));
    let tools = caps["tools"].as_array().unwrap();
    for name in [
        "epaper_upload_ebook",
        "epaper_set_device_alias",
        "epaper_select_device",
        "epaper_update_settings",
        "epaper_install_dictionary",
        "epaper_stage_firmware_update",
    ] {
        assert!(!tools.contains(&json!(name)), "{name}");
    }
    for name in [
        "epaper_list_files",
        "epaper_get_reading_history",
        "epaper_set_sleep_image",
    ] {
        assert!(tools.contains(&json!(name)), "{name}");
    }
    assert_eq!(caps["write_identity_available"], false);
    assert!(caps["panel_size"].is_null());
    assert_eq!(
        mcp.call("set_device_alias", json!({"alias":"Reader"}))["code"],
        "IDENTITY_UNAVAILABLE"
    );
    let image_path = root.path().join("uploads/sleep.png");
    image::GrayImage::from_pixel(10, 10, image::Luma([0]))
        .save(&image_path)
        .unwrap();
    let mut args = json!({"local_path":image_path,"orientation":"landscape"});
    assert_eq!(
        mcp.call("set_sleep_image", args.clone())["code"],
        "DISPLAY_SIZE_REQUIRED"
    );
    args["panel_size"] = json!({"width":400,"height":600});
    let preview = mcp.ok("set_sleep_image", args);
    assert_eq!(preview["width"], 600);
    assert_eq!(preview["height"], 400);
    assert_eq!(preview["device_image"]["width"], 400);
    assert_eq!(preview["device_image"]["height"], 600);
}

#[test]
fn signed_epub_requires_explicit_opt_out_before_upload() {
    let root = local();
    let reader = Reader::new();
    let mut mcp = Mcp::new(root.path(), &reader.addr);
    let signed = epub_fixture(true);
    let source = root.path().join("uploads/Signed.epub");
    fs::write(&source, &signed).unwrap();
    let result = mcp.call(
        "upload_ebook",
        json!({"local_path":source,"target_subdir":"signed"}),
    );
    assert_eq!(result["code"], "EPUB_SIGNED");
    assert!(
        !reader
            .state
            .lock()
            .unwrap()
            .folders
            .contains("/books/signed")
    );
    mcp.ok(
        "upload_ebook",
        json!({"local_path":source,"target_subdir":"signed","optimize_epub":false}),
    );
    assert_eq!(
        reader.state.lock().unwrap().files["/books/signed/Signed.epub"],
        signed
    );
}

struct Barrier {
    reached: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
}

impl Barrier {
    fn new() -> (Self, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (reached, observe) = mpsc::channel();
        let (resume, release) = mpsc::channel();
        (
            Self {
                reached,
                resume: release,
            },
            observe,
            resume,
        )
    }

    fn wait(self) {
        let _ = self.reached.send(());
        let _ = self.resume.recv_timeout(Duration::from_secs(10));
    }
}

fn status_until(
    runtime: &Path,
    condition: impl Fn(&[crosspoint_desktop_status::Snapshot]) -> bool,
) -> Vec<crosspoint_desktop_status::Snapshot> {
    let start = std::time::Instant::now();
    loop {
        let snapshots = crosspoint_desktop_status::scan(runtime).unwrap().snapshots;
        if condition(&snapshots) {
            return snapshots;
        }
        assert!(start.elapsed() < Duration::from_secs(6), "{snapshots:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn desktop_observes_sending_and_verification_with_or_without_protocol_progress() {
    use crosspoint_desktop_status::{Lifecycle, Outcome, Phase};

    for observed in [false, true] {
        for token in [false, true] {
            let reader = Reader::new();
            let root = local();
            let runtime = root.path().join("runtime");
            let book = root.path().join("uploads/私人资料.txt");
            std::fs::write(&book, BOOK).unwrap();
            let (upload, uploaded, ack) = Barrier::new();
            let (download, verifying, done) = Barrier::new();
            {
                let mut device = reader.state.lock().unwrap();
                device.upload_barrier = Some(upload);
                device.download_barrier = Some(download);
            }
            let mut mcp = Mcp::with_status(
                root.path(),
                &reader.addr,
                observed.then_some(runtime.as_path()),
            );
            let request = thread::spawn(move || {
                let mut params = json!({
                    "name":"epaper_upload_ebook",
                    "arguments":{"local_path":book,"optimize_epub":false}
                });
                if token {
                    params["_meta"] = json!({"progressToken":"upload"});
                }
                let result = mcp.request("tools/call", params);
                (mcp, result)
            });
            uploaded.recv_timeout(Duration::from_secs(6)).unwrap();
            if observed {
                status_until(&runtime, |snapshots| {
                    snapshots.iter().any(|s| {
                        s.lifecycle == Lifecycle::Initialized
                            && s.last_result.is_none()
                            && s.jobs.iter().any(|job| {
                                job.phase == Phase::Sending
                                    && job.bytes_done == Some(BOOK.len() as u64)
                                    && job.bytes_total == job.bytes_done
                            })
                    })
                });
            } else {
                assert!(!runtime.exists());
            }
            ack.send(()).unwrap();
            verifying.recv_timeout(Duration::from_secs(6)).unwrap();
            if observed {
                status_until(&runtime, |snapshots| {
                    snapshots.iter().any(|s| {
                        s.last_result.is_none()
                            && s.jobs.iter().any(|job| job.phase == Phase::Verifying)
                    })
                });
            }
            done.send(()).unwrap();
            let (mut mcp, result) = request.join().unwrap();
            assert_eq!(
                result["structuredContent"]["data"]["checksum_verified"],
                true
            );
            assert_eq!(!mcp.progress.is_empty(), token);
            if observed {
                let snapshots = status_until(&runtime, |snapshots| {
                    snapshots.iter().any(|s| {
                        s.jobs.is_empty()
                            && s.last_result
                                .as_ref()
                                .is_some_and(|r| r.outcome == Outcome::VerifiedBook)
                    })
                });
                let snapshot = &snapshots[0];
                assert_eq!(
                    snapshot.client_label.as_deref(),
                    Some("Rust integration test")
                );
                let path = runtime
                    .join("sessions")
                    .join(format!("{}.json", snapshot.session_id));
                let contents = fs::read_to_string(&path).unwrap();
                assert!(!contents.contains("私人资料"));
                assert!(!contents.contains(DEVICE));
                assert!(!contents.contains("local_path"));
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    assert_eq!(
                        fs::metadata(&runtime).unwrap().permissions().mode() & 0o777,
                        0o700
                    );
                    assert_eq!(
                        fs::metadata(path).unwrap().permissions().mode() & 0o777,
                        0o600
                    );
                }
                drop(mcp.stdin.take());
                assert!(mcp.child.wait().unwrap().success());
                status_until(&runtime, |snapshots| {
                    snapshots.iter().any(|s| {
                        s.lifecycle == Lifecycle::Closed
                            && s.jobs.is_empty()
                            && s.seq > snapshot.seq
                    })
                });
            }
        }
    }
}

#[test]
fn desktop_keeps_uncertain_write_across_read_only_calls_and_isolates_sessions() {
    use crosspoint_desktop_status::{Lifecycle, Outcome};
    let reader = Reader::new();
    let root = local();
    let runtime = root.path().join("runtime");
    let book = root.path().join("uploads/uncertain.txt");
    fs::write(&book, BOOK).unwrap();
    reader.state.lock().unwrap().corrupt_download = true;
    let mut first = Mcp::with_status(root.path(), &reader.addr, Some(&runtime));
    let mut second = Mcp::with_status(root.path(), &reader.addr, Some(&runtime));
    let snapshots = status_until(&runtime, |snapshots| {
        snapshots.len() == 2
            && snapshots
                .iter()
                .all(|session| session.lifecycle == Lifecycle::Initialized)
    });
    assert_ne!(snapshots[0].session_id, snapshots[1].session_id);
    assert!(snapshots.iter().all(|session| session.device.is_none()));
    assert_eq!(
        first.call("upload_ebook", json!({"local_path":book}))["state"],
        "unknown"
    );
    second.request("ping", json!({}));
    first.ok("discover_devices", json!({}));
    first.ok("list_wifi", json!({}));
    let snapshots = status_until(&runtime, |snapshots| {
        snapshots.iter().any(|s| {
            s.last_result
                .as_ref()
                .is_some_and(|r| r.outcome == Outcome::Unknown)
        })
    });
    assert_eq!(
        snapshots.iter().filter(|s| s.last_result.is_some()).count(),
        1
    );
    for entry in fs::read_dir(runtime.join("sessions")).unwrap().flatten() {
        let Ok(contents) = fs::read_to_string(entry.path()) else {
            continue;
        };
        assert!(!contents.contains("network-test-secret"));
        assert!(!contents.contains("uncertain.txt"));
    }

    let blocked = root.path().join("not-a-directory");
    fs::write(&blocked, "keep").unwrap();
    let mut third = Mcp::with_status(root.path(), &reader.addr, Some(&blocked));
    assert_eq!(third.ok("get_status", json!({}))["model"], "X3");
    assert_eq!(fs::read_to_string(blocked).unwrap(), "keep");
}
