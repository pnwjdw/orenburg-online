use bitflags::bitflags;

use crate::{Ui, sys};

bitflags! {
    /// Flags that can be applied to subsequently submitted items.
    #[repr(transparent)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct ItemFlags: i32 {
        /// No item flags.
        const NONE = sys::ImGuiItemFlags_None as i32;
        /// Disable keyboard tabbing while retaining directional navigation.
        const NO_TAB_STOP = sys::ImGuiItemFlags_NoTabStop as i32;
        /// Disable keyboard and gamepad navigation.
        const NO_NAV = sys::ImGuiItemFlags_NoNav as i32;
        /// Prevent the item from receiving default navigation focus.
        const NO_NAV_DEFAULT_FOCUS = sys::ImGuiItemFlags_NoNavDefaultFocus as i32;
        /// Enable repeat behavior for button-like items.
        const BUTTON_REPEAT = sys::ImGuiItemFlags_ButtonRepeat as i32;
        /// Automatically close a parent popup after activating a menu item or selectable.
        const AUTO_CLOSE_POPUPS = sys::ImGuiItemFlags_AutoClosePopups as i32;
        /// Allow duplicate item IDs without a debug conflict warning.
        const ALLOW_DUPLICATE_ID = sys::ImGuiItemFlags_AllowDuplicateId as i32;
        /// Apply `InputText` keyboard edits to the backing value while typing.
        const LIVE_EDIT_ON_INPUT_TEXT = sys::ImGuiItemFlags_LiveEditOnInputText as i32;
        /// Apply scalar keyboard edits to the backing value while typing.
        const LIVE_EDIT_ON_INPUT_SCALAR = sys::ImGuiItemFlags_LiveEditOnInputScalar as i32;
        /// Apply text and scalar keyboard edits to backing values while typing.
        const LIVE_EDIT_ON_INPUT = sys::ImGuiItemFlags_LiveEditOnInput as i32;
        /// Display a mixed or indeterminate value, useful for multi-object property editors.
        const MIXED_VALUE = sys::ImGuiItemFlags_MixedValue as i32;
    }
}

bitflags! {
    /// Flags recorded for the last submitted item.
    ///
    /// This includes the public flags accepted by [`Ui::push_item_flag`] plus
    /// read-only state such as [`Self::DISABLED`]. Unknown internal bits are
    /// retained when returned by [`Ui::item_flags`].
    #[repr(transparent)]
    #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
    pub struct ItemStateFlags: i32 {
        /// No item flags.
        const NONE = sys::ImGuiItemFlags_None as i32;
        /// Keyboard tabbing was disabled while retaining directional navigation.
        const NO_TAB_STOP = sys::ImGuiItemFlags_NoTabStop as i32;
        /// Keyboard and gamepad navigation was disabled.
        const NO_NAV = sys::ImGuiItemFlags_NoNav as i32;
        /// The item could not receive default navigation focus.
        const NO_NAV_DEFAULT_FOCUS = sys::ImGuiItemFlags_NoNavDefaultFocus as i32;
        /// Repeat behavior was enabled for the item.
        const BUTTON_REPEAT = sys::ImGuiItemFlags_ButtonRepeat as i32;
        /// The item could automatically close its parent popup.
        const AUTO_CLOSE_POPUPS = sys::ImGuiItemFlags_AutoClosePopups as i32;
        /// Duplicate IDs were allowed for the item.
        const ALLOW_DUPLICATE_ID = sys::ImGuiItemFlags_AllowDuplicateId as i32;
        /// `InputText` keyboard edits were applied while typing.
        const LIVE_EDIT_ON_INPUT_TEXT = sys::ImGuiItemFlags_LiveEditOnInputText as i32;
        /// Scalar keyboard edits were applied while typing.
        const LIVE_EDIT_ON_INPUT_SCALAR = sys::ImGuiItemFlags_LiveEditOnInputScalar as i32;
        /// Text and scalar keyboard edits were applied while typing.
        const LIVE_EDIT_ON_INPUT = sys::ImGuiItemFlags_LiveEditOnInput as i32;
        /// The item represented a mixed or indeterminate value.
        const MIXED_VALUE = sys::ImGuiItemFlags_MixedValue as i32;
        /// The last item was disabled.
        const DISABLED = sys::ImGuiItemFlags_Disabled as i32;
    }
}

impl Default for ItemFlags {
    fn default() -> Self {
        Self::NONE
    }
}

impl Default for ItemStateFlags {
    fn default() -> Self {
        Self::NONE
    }
}

impl From<ItemFlags> for ItemStateFlags {
    fn from(flags: ItemFlags) -> Self {
        Self::from_bits_retain(flags.bits())
    }
}

create_token!(
    /// Tracks item flags pushed with [`Ui::push_item_flag`].
    pub struct ItemFlagStackToken<'ui>;

    pop crate::scope::NativeScopePop::PopItemFlag;

    /// Pops item flags pushed with [`Ui::push_item_flag`].
    #[doc(alias = "PopItemFlag")]
    drop { unsafe { sys::igPopItemFlag() } }
);

impl ItemFlagStackToken<'_> {
    /// Pops the item flag scope.
    ///
    /// # Panics
    ///
    /// Panics under the same conditions as [`Self::end`].
    pub fn pop(self) {
        self.end()
    }
}

impl Ui {
    /// Returns the flags recorded for the last submitted item.
    ///
    /// Unknown bits introduced by newer Dear ImGui versions are retained.
    #[doc(alias = "GetItemFlags")]
    pub fn item_flags(&self) -> ItemStateFlags {
        self.run_with_bound_context(|| unsafe {
            ItemStateFlags::from_bits_retain(sys::igGetItemFlags())
        })
    }

    /// Enables or disables flags for subsequently submitted items.
    ///
    /// The returned token restores the previous item flags when dropped.
    #[doc(alias = "PushItemFlag")]
    pub fn push_item_flag(&self, flags: ItemFlags, enabled: bool) -> ItemFlagStackToken<'_> {
        self.run_with_bound_context(|| unsafe { sys::igPushItemFlag(flags.bits(), enabled) });
        ItemFlagStackToken::new(self)
    }

    /// Runs `f` with the requested item flags enabled or disabled.
    ///
    /// The previous flags are restored even if `f` panics.
    #[doc(alias = "PushItemFlag", alias = "PopItemFlag")]
    pub fn with_item_flag<R>(&self, flags: ItemFlags, enabled: bool, f: impl FnOnce() -> R) -> R {
        let flags = self.push_item_flag(flags, enabled);
        let result = f();
        drop(flags);
        result
    }
}


