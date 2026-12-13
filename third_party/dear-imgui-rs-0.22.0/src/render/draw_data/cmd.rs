use super::callbacks::{StandardDrawCallback, classify_standard_draw_callback};
use crate::draw::RawDrawCallback;
use crate::sys;
use crate::texture::{TextureId, effective_texture_id};
use std::fmt;
use std::slice;

/// Iterator over draw commands
pub struct DrawCmdIterator<'a> {
    draw_list: &'a sys::ImDrawList,
    iter: slice::Iter<'a, sys::ImDrawCmd>,
}

impl<'a> DrawCmdIterator<'a> {
    pub(super) fn new(
        draw_list: &'a sys::ImDrawList,
        iter: slice::Iter<'a, sys::ImDrawCmd>,
    ) -> Self {
        Self { draw_list, iter }
    }
}

impl<'a> Iterator for DrawCmdIterator<'a> {
    type Item = DrawCmd<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        self.iter.next().map(
            |cmd| match classify_standard_draw_callback(cmd.UserCallback) {
                Some(StandardDrawCallback::ResetRenderState) => DrawCmd::ResetRenderState,
                Some(StandardDrawCallback::SetSamplerLinear) => DrawCmd::SetSamplerLinear,
                Some(StandardDrawCallback::SetSamplerNearest) => DrawCmd::SetSamplerNearest,
                Some(StandardDrawCallback::SetSamplerFromTexture) => DrawCmd::SetSamplerFromTexture,
                None => match cmd.UserCallback {
                    Some(callback) => DrawCmd::RawCallback(RawCallbackCommand {
                        callback,
                        draw_list: self.draw_list,
                        command: cmd,
                    }),
                    None => {
                        let cmd_params = DrawCmdParams {
                            clip_rect: [
                                cmd.ClipRect.x,
                                cmd.ClipRect.y,
                                cmd.ClipRect.z,
                                cmd.ClipRect.w,
                            ],
                            texture_id: unsafe { effective_texture_id(&cmd.TexRef) },
                            vtx_offset: cmd.VtxOffset as usize,
                            idx_offset: cmd.IdxOffset as usize,
                        };
                        DrawCmd::Elements {
                            count: cmd.ElemCount as usize,
                            cmd_params,
                        }
                    }
                },
            },
        )
    }
}

/// Parameters for a draw command
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct DrawCmdParams {
    /// Clipping rectangle [left, top, right, bottom]
    pub clip_rect: [f32; 4],
    /// Texture ID to use for rendering
    ///
    /// This is the effective ID resolved from either a legacy `TextureId` or a
    /// managed `ImTextureData` reference when the command is iterated.
    pub texture_id: TextureId,
    /// Vertex buffer offset
    pub vtx_offset: usize,
    /// Index buffer offset
    pub idx_offset: usize,
}

/// A draw command
#[derive(Debug)]
pub enum DrawCmd<'draw> {
    /// Elements to draw
    Elements {
        /// The number of indices used for this draw command
        count: usize,
        cmd_params: DrawCmdParams,
    },
    /// Reset render state
    ResetRenderState,
    /// Switch texture sampling to linear/filtering.
    SetSamplerLinear,
    /// Switch texture sampling to nearest/point.
    SetSamplerNearest,
    /// Use the sampler settings associated with each texture.
    SetSamplerFromTexture,
    /// Raw callback
    RawCallback(RawCallbackCommand<'draw>),
}

/// One borrowed, non-standard native draw callback at its exact command position.
///
/// This value is intentionally neither `Clone` nor detachable from the source draw list. Renderer
/// backends may either reject it before draw side effects or consume it exactly once through
/// [`Self::invoke`] while their documented transient render state is installed.
#[must_use = "a renderer must invoke or explicitly reject a raw callback command"]
pub struct RawCallbackCommand<'draw> {
    callback: RawDrawCallback,
    draw_list: &'draw sys::ImDrawList,
    command: &'draw sys::ImDrawCmd,
}

impl fmt::Debug for RawCallbackCommand<'_> {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("RawCallbackCommand")
            .field("callback", &(self.callback as usize))
            .field("draw_list", &(self.draw_list as *const sys::ImDrawList))
            .field("command", &(self.command as *const sys::ImDrawCmd))
            .finish()
    }
}

impl RawCallbackCommand<'_> {
    /// Invokes the callback once with the exact parent draw list and native command.
    ///
    /// # Safety
    ///
    /// The caller must support the callback's native ABI and install any transient renderer state
    /// promised by its backend before invoking it. The registered callback must satisfy the
    /// contract of [`crate::DrawListMut::add_callback`], including never unwinding or throwing
    /// across the C ABI boundary. Renderer state modified by the callback remains modified until a
    /// later explicit reset command; backends must not invent an implicit reset.
    pub unsafe fn invoke(self) {
        unsafe {
            (self.callback)(
                self.draw_list as *const sys::ImDrawList,
                self.command as *const sys::ImDrawCmd,
            );
        }
    }
}


