use std::cell::RefCell;
use std::sync::{Arc, OnceLock, RwLock};

use tokio::task_local;

use crate::{Bros, LocalBros};

task_local! {
    static TASK_BROS: RefCell<Option<Arc<dyn Bros>>>;
}

static GLOBAL_BROS: OnceLock<RwLock<Arc<dyn Bros>>> = OnceLock::new();

pub struct CurrentBrosToken {
    previous: Option<Arc<dyn Bros>>,
    scope: TokenScope,
}

enum TokenScope {
    TaskLocal,
    Global,
}

impl CurrentBrosToken {
    pub fn restore(self) {
        reset_current_bros(self);
    }

    pub fn as_ref(&self) -> Option<&Arc<dyn Bros>> {
        self.previous.as_ref()
    }
}

fn default_bros() -> Arc<dyn Bros> {
    Arc::new(LocalBros::new())
}

fn global_bros_cell() -> &'static RwLock<Arc<dyn Bros>> {
    GLOBAL_BROS.get_or_init(|| RwLock::new(default_bros()))
}

pub async fn with_current_bros_scope<F, R>(future: F) -> R
where
    F: std::future::Future<Output = R>,
{
    TASK_BROS.scope(RefCell::new(None), future).await
}

pub fn get_current_bros() -> Arc<dyn Bros> {
    if let Ok(current) = TASK_BROS.try_with(|cell| cell.borrow().clone()) {
        return current.unwrap_or_else(|| global_bros_cell().read().unwrap().clone());
    }
    global_bros_cell().read().unwrap().clone()
}

pub fn set_current_bros(bros: Arc<dyn Bros>) -> CurrentBrosToken {
    if let Ok(previous) = TASK_BROS.try_with(|cell| cell.borrow().clone()) {
        let _ = TASK_BROS.try_with(|cell| {
            *cell.borrow_mut() = Some(bros);
        });
        return CurrentBrosToken {
            previous,
            scope: TokenScope::TaskLocal,
        };
    }
    let mut guard = global_bros_cell().write().unwrap();
    let previous = guard.clone();
    *guard = bros;
    CurrentBrosToken {
        previous: Some(previous),
        scope: TokenScope::Global,
    }
}

pub fn reset_current_bros(token: CurrentBrosToken) {
    match token.scope {
        TokenScope::TaskLocal => {
            let _ = TASK_BROS.try_with(|cell| {
                *cell.borrow_mut() = token.previous;
            });
        }
        TokenScope::Global => {
            let mut guard = global_bros_cell().write().unwrap();
            *guard = token.previous.unwrap_or_else(default_bros);
        }
    }
}
