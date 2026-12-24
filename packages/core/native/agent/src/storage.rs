use arccode_server::Store;
use napi::bindgen_prelude::{AsyncTask, Error, Result};
use napi::{Env, Task};
use napi_derive::napi;
use std::{
    path::Path,
    sync::{Arc, Mutex},
};

#[napi]
pub struct ServerStorage {
    db: Arc<Mutex<Option<Store>>>,
}

pub struct Query {
    db: Arc<Mutex<Option<Store>>>,
    request: Option<String>,
}

fn unavailable() -> Error {
    Error::from_reason("ArcCode storage is unavailable")
}

impl Task for Query {
    type Output = String;
    type JsValue = String;

    fn compute(&mut self) -> Result<String> {
        let mut connection = self.db.lock().map_err(|_| unavailable())?;
        let Some(request) = &self.request else {
            connection.take();
            return Ok("null".into());
        };
        connection
            .as_mut()
            .ok_or_else(unavailable)?
            .execute(request)
            .map_err(|error| {
                Error::from_reason(format!(
                    "ArcCode storage request failed ({:?})",
                    error.sqlite_error_code()
                ))
            })
    }

    fn resolve(&mut self, _: Env, reply: String) -> Result<String> {
        Ok(reply)
    }
}

#[napi]
impl ServerStorage {
    #[napi(constructor)]
    pub fn new(path: String) -> Result<Self> {
        let db = Store::open(Path::new(&path)).map_err(|_| unavailable())?;
        Ok(Self {
            db: Arc::new(Mutex::new(Some(db))),
        })
    }

    #[napi]
    pub fn query(&self, request: String) -> AsyncTask<Query> {
        AsyncTask::new(Query {
            db: self.db.clone(),
            request: Some(request),
        })
    }

    #[napi]
    pub fn close(&self) -> AsyncTask<Query> {
        AsyncTask::new(Query {
            db: self.db.clone(),
            request: None,
        })
    }
}
