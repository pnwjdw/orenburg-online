//! Backend-only support for Dear ImGui's transient `Renderer_RenderState` slot.

use std::{ffi::c_void, marker::PhantomData, ptr::NonNull};

use crate::sys;

/// Failure while publishing or validating a renderer callback state slot.
///
/// This is backend support rather than an application-level callback API. Backends map these
/// cases into their public error types, which retain API-specific context.
#[doc(hidden)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RendererRenderStateGuardError {
    /// Dear ImGui did not provide a Platform IO record for the active Context.
    MissingPlatformIo,
    /// A renderer has already published transient callback state for this draw scope.
    AlreadyOccupied,
    /// A raw callback replaced the state published by the renderer.
    Drift,
}

/// RAII publication for one backend-owned, callback-scoped renderer state value.
///
/// The guard borrows its state for the whole installation interval, clears only the pointer it
/// installed on early return or unwind, and preserves a foreign replacement for the backend to
/// report as drift. It intentionally does not expose a safe application callback abstraction.
#[doc(hidden)]
pub struct RendererRenderStateGuard<'state, State> {
    platform_io: NonNull<sys::ImGuiPlatformIO>,
    expected: NonNull<State>,
    _state: PhantomData<&'state mut State>,
}

impl<'state, State> RendererRenderStateGuard<'state, State> {
    /// Checks that the callback-state slot is usable before renderer draw side effects begin.
    ///
    /// # Safety
    ///
    /// `platform_io` must point to a live `ImGuiPlatformIO` for the current Context. It must
    /// remain valid for the later guard installation and validation.
    pub unsafe fn preflight(
        platform_io: *mut sys::ImGuiPlatformIO,
    ) -> Result<(), RendererRenderStateGuardError> {
        let platform_io =
            NonNull::new(platform_io).ok_or(RendererRenderStateGuardError::MissingPlatformIo)?;
        if unsafe { platform_io.as_ref().Renderer_RenderState }.is_null() {
            Ok(())
        } else {
            Err(RendererRenderStateGuardError::AlreadyOccupied)
        }
    }

    /// Publishes `state` for raw callbacks until this guard is finished or dropped.
    ///
    /// # Safety
    ///
    /// `platform_io` must point to the live Platform IO for the renderer-owned current Context.
    /// No code may replace or free that record until the returned guard is finished or dropped.
    /// Raw callbacks may inspect the slot, but must not replace it.
    pub unsafe fn install(
        platform_io: *mut sys::ImGuiPlatformIO,
        state: &'state mut State,
    ) -> Result<Self, RendererRenderStateGuardError> {
        let platform_io =
            NonNull::new(platform_io).ok_or(RendererRenderStateGuardError::MissingPlatformIo)?;
        unsafe { Self::preflight(platform_io.as_ptr()) }?;
        let expected = NonNull::from(state);
        unsafe {
            (*platform_io.as_ptr()).Renderer_RenderState = expected.cast::<c_void>().as_ptr();
        }
        Ok(Self {
            platform_io,
            expected,
            _state: PhantomData,
        })
    }

    /// Confirms that no callback replaced the state owned by this renderer.
    pub fn validate(&self) -> Result<(), RendererRenderStateGuardError> {
        if unsafe { self.platform_io.as_ref().Renderer_RenderState }
            == self.expected.cast::<c_void>().as_ptr()
        {
            Ok(())
        } else {
            Err(RendererRenderStateGuardError::Drift)
        }
    }

    /// Mutably borrows the renderer state published by this guard.
    ///
    /// Renderers use this between raw callback invocations to keep transient state observations in
    /// sync with the commands they record. The guard's exclusive lifetime prevents another Rust
    /// owner from mutating the value concurrently.
    pub fn state_mut(&mut self) -> &mut State {
        unsafe { self.expected.as_mut() }
    }

    /// Clears the state slot after validating its ownership.
    pub fn finish(self) -> Result<(), RendererRenderStateGuardError> {
        let result = self.validate();
        if result.is_ok() {
            unsafe {
                (*self.platform_io.as_ptr()).Renderer_RenderState = std::ptr::null_mut();
            }
        }
        result
    }
}

impl<State> Drop for RendererRenderStateGuard<'_, State> {
    fn drop(&mut self) {
        if unsafe { self.platform_io.as_ref().Renderer_RenderState }
            == self.expected.cast::<c_void>().as_ptr()
        {
            unsafe {
                (*self.platform_io.as_ptr()).Renderer_RenderState = std::ptr::null_mut();
            }
        }
    }
}


