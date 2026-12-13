//! Window screenshot readback isolated from DirectX 12 shader compilation.

use super::{AsyncComputeTaskPool, Resource, TaskPool, TaskPoolBuilder};
use std::{future::Future, sync::OnceLock};
use wgpu::Backend;

/// Owned by the screenshot plugin's render world; starts only for a DX12 request.
#[derive(Default, Resource)]
pub(super) struct ReadbackScheduler {
    worker: OnceLock<TaskPool>,
}

impl ReadbackScheduler {
    pub(super) fn queue(
        &self,
        backend: Option<Backend>,
        finish: impl Future<Output = ()> + Send + 'static,
    ) {
        self.pool(backend).spawn(finish).detach();
    }

    fn pool(&self, backend: Option<Backend>) -> &TaskPool {
        if backend == Some(Backend::Dx12) {
            self.worker.get_or_init(|| {
                TaskPoolBuilder::new()
                    .num_threads(1)
                    .thread_name("Window screenshot readback".into())
                    .build()
            })
        } else {
            AsyncComputeTaskPool::get()
        }
    }
}


