use arccode_agent_engine::control;
use napi_derive::napi;

#[napi]
#[derive(Default)]
pub struct RunState(control::RunState);

#[napi]
impl RunState {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    #[napi(getter)]
    pub fn joinable(&self) -> bool {
        self.0.joinable()
    }
    #[napi(getter)]
    pub fn stopping(&self) -> bool {
        self.0.stopping()
    }
    #[napi(getter)]
    pub fn silenced(&self) -> bool {
        self.0.silenced()
    }
    #[napi]
    pub fn silence(&mut self) {
        self.0.silence()
    }
    #[napi]
    pub fn interrupt(&mut self) -> bool {
        self.0.interrupt()
    }
    #[napi]
    pub fn settle(&mut self) {
        self.0.settle()
    }
    #[napi]
    pub fn poke(&mut self) {
        self.0.poke()
    }
    #[napi]
    pub fn begin_check(&mut self) {
        self.0.begin_check()
    }
    #[napi]
    pub fn retry(&self, next: bool) -> bool {
        self.0.retry(next)
    }
}

#[napi]
#[derive(Default)]
pub struct ApprovalIndex(control::ApprovalIndex);

#[napi]
impl ApprovalIndex {
    #[napi(constructor)]
    pub fn new() -> Self {
        Self::default()
    }
    #[napi]
    pub fn insert(
        &mut self,
        id: String,
        session: String,
        message: Option<String>,
        required: bool,
    ) -> bool {
        self.0.insert(id, session, message, required)
    }
    #[napi]
    pub fn claim(&mut self, id: String) -> bool {
        self.0.claim(&id)
    }
    #[napi]
    pub fn release(&mut self, id: String) {
        self.0.release(&id)
    }
    #[napi]
    pub fn remove(&mut self, id: String) {
        self.0.remove(&id)
    }
    #[napi]
    pub fn close(&mut self) -> Vec<String> {
        self.0.close()
    }
    #[napi]
    pub fn session(&self, session: String) -> Vec<String> {
        self.0.session(&session)
    }
    #[napi]
    pub fn siblings(&self, session: String, message: Option<String>) -> Vec<String> {
        self.0.siblings(&session, message.as_deref())
    }
    #[napi]
    pub fn recheck(&self) -> Vec<String> {
        self.0.recheck()
    }
}

#[napi]
pub struct PluginPlan(control::PluginPlan);

#[napi]
impl PluginPlan {
    #[napi(constructor)]
    pub fn new(pre: Vec<String>, post: Vec<String>, guarded: Vec<String>) -> Self {
        Self(control::PluginPlan::new(pre, post, guarded))
    }
    #[napi]
    pub fn select(&mut self, target: String, remove: bool) -> bool {
        self.0.select(&target, remove)
    }
    #[napi]
    pub fn replace(&mut self, target: String, id: Option<String>) {
        self.0.replace(target, id)
    }
    #[napi]
    pub fn order(&self, packages: Vec<String>) -> Vec<u32> {
        self.0.order(packages)
    }
}
