//! Per-turn capability. Long builds outlive a single bridge HTTP request.
use crate::McpError;
use coranto_acp::BoxFuture;
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::{sync::Mutex, task::JoinHandle};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CmakePlan {
    pub targets: Vec<String>,
    pub tests: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Check {
    #[serde(skip)]
    pub plan: Option<CmakePlan>,
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

type Executor = Box<dyn Fn(Check) -> BoxFuture<'static, String> + Send + Sync>;
pub struct Verification {
    execute: Executor,
    pending: Mutex<Option<JoinHandle<String>>>,
}

impl Verification {
    pub fn new(execute: Executor) -> Self {
        Self {
            execute,
            pending: Mutex::new(None),
        }
    }
    pub(crate) fn tools() -> Value {
        json!({"tools":[
            {"name":"run_verification","description":"Run one local build or test in this revision's offline worktree. Direct argv, no shell expansion. /tmp is private per call. For long jobs call wait_verification until finished.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["name","program","args"],"properties":{
                "name":{"type":"string","maxLength":100},"program":{"type":"string"},"args":{"type":"array","items":{"type":"string"}},"stdin":{"type":"string","description":"Optional reproducer text for a relative build binary","maxLength":16384},"timeout_secs":{"type":"integer","minimum":1,"maximum":7200}
            }}},
            {"name":"verify_cmake","description":"Offline managed CMake review. Warm the target branch compiler cache, then build and test PR HEAD and the merge tree separately. For LLVM select the required build targets and focused clang/test/... or llvm/test/... lit paths. Prioritize tests modified by the PR. Other projects run CTest with tests=[] for all tests. Poll wait_verification until complete.",
            "inputSchema":{"type":"object","additionalProperties":false,"required":["targets","tests"],"properties":{
                "targets":{"type":"array","items":{"type":"string"},"minItems":1,"maxItems":16},
                "tests":{"type":"array","items":{"type":"string"},"maxItems":32}
            }}},
            {"name":"wait_verification","description":"Wait up to 20 seconds for the current verification and read exit status and output. Repeat while running.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{}}}
        ]})
    }
    pub(crate) async fn call(&self, name: &str, args: Value) -> Result<Value, McpError> {
        let invalid = |reason: &str| McpError::InvalidArgument {
            field: "arguments",
            reason: reason.into(),
        };
        let mut slot = self
            .pending
            .try_lock()
            .map_err(|_| invalid("another call in progress"))?;
        if matches!(name, "run_verification" | "verify_cmake") {
            if slot.is_some() {
                return Err(invalid("collect previous result with wait_verification"));
            }
            let check: Check = if name == "verify_cmake" {
                Check {
                    plan: Some(serde_json::from_value(args)?),
                    name: "CMake".into(),
                    program: String::new(),
                    args: vec![],
                    stdin: None,
                    timeout_secs: None,
                }
            } else {
                serde_json::from_value(args)?
            };
            if check.name.trim().is_empty()
                || check.name.chars().count() > 100
                || check.stdin.as_ref().is_some_and(|s| s.len() > 65536)
                || check.name.chars().any(char::is_control)
                || !(1..=7200).contains(&check.timeout_secs.unwrap_or(600))
            {
                return Err(invalid("invalid name or timeout"));
            }
            *slot = Some(tokio::spawn((self.execute)(check)));
        } else if args != json!({}) {
            return Err(invalid("wait takes no arguments"));
        }
        let job = slot
            .as_mut()
            .ok_or_else(|| invalid("no pending verification"))?;
        let text = match tokio::time::timeout(std::time::Duration::from_secs(20), job).await {
            Ok(result) => {
                *slot = None;
                result.map_err(|_| McpError::Sink("verification interrupted".into()))?
            }
            Err(_) => "Running. Call wait_verification again.".into(),
        };
        Ok(json!({"content":[{"type":"text","text":text}]}))
    }
}

#[tokio::test]
async fn verification_rejects_overrides_and_returns_result() {
    let v = Verification::new(Box::new(|c| Box::pin(async move { c.program })));
    let mut args = json!({"name":"check","program":"cargo","args":["test"],"cwd":"/"});
    assert!(v.call("run_verification", args.clone()).await.is_err());
    args.as_object_mut().unwrap().remove("cwd");
    assert_eq!(
        v.call("run_verification", args).await.unwrap()["content"][0]["text"],
        "cargo"
    );
    assert!(v.call("wait_verification", json!({})).await.is_err());
}
