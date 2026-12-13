use std::path::PathBuf;
use std::ptr;

use crate::ini_settings::{IniSettingsRetention, IniSettingsRetentionError};
use crate::sys;

use super::Context;
use super::binding::{CTX_MUTEX, with_bound_context};

impl Context {
    /// Returns the Context-owned `.ini` retention configuration.
    ///
    /// Native state modified through unsafe FFI is validated before it is returned.
    #[doc(alias = "Platform_SessionDate")]
    #[doc(alias = "ConfigIniSettingsSaveLastUsedDate")]
    #[doc(alias = "ConfigIniSettingsAutoDiscardMonths")]
    pub fn ini_settings_retention(
        &self,
    ) -> Result<IniSettingsRetention, IniSettingsRetentionError> {
        let _guard = CTX_MUTEX.lock();
        unsafe {
            let platform_io = self.platform_io_ptr("Context::ini_settings_retention()");
            let io = self.io_ptr("Context::ini_settings_retention()");
            IniSettingsRetention::from_raw(
                (*platform_io).Platform_SessionDate,
                (*io).ConfigIniSettingsSaveLastUsedDate,
                (*io).ConfigIniSettingsAutoDiscardMonths,
            )
        }
    }

    /// Atomically configures the session date and `.ini` retention behavior.
    ///
    /// This must be called before loading settings and before the first Dear ImGui frame. Automatic
    /// cleanup runs while settings are loaded, and Dear ImGui copies the platform session date at
    /// frame start. Mutating the policy after either boundary would silently produce mixed state.
    ///
    /// Enabling [`IniSettingsRetention::AutoDiscard`] removes supported settings that have no
    /// `LastUsed` field on the next load, including settings written before date recording was
    /// enabled.
    ///
    /// ```compile_fail
    /// # use dear_imgui_rs::{Context, IniSettingsRetention};
    /// let mut context = Context::create();
    /// context.io_mut().set_ini_settings_auto_discard_months(None);
    /// let _ = IniSettingsRetention::disabled();
    /// ```
    ///
    /// ```compile_fail
    /// # use dear_imgui_rs::Context;
    /// let mut context = Context::create();
    /// context.platform_io_mut().set_session_date(None);
    /// ```
    #[doc(alias = "Platform_SessionDate")]
    #[doc(alias = "ConfigIniSettingsSaveLastUsedDate")]
    #[doc(alias = "ConfigIniSettingsAutoDiscardMonths")]
    pub fn set_ini_settings_retention(
        &mut self,
        retention: IniSettingsRetention,
    ) -> Result<(), IniSettingsRetentionError> {
        retention.validate()?;
        let (session_date, save_last_used_date, auto_discard_months) = retention.raw_parts();

        let _guard = CTX_MUTEX.lock();
        if unsafe { (*self.raw).FrameCount } != 0 {
            return Err(IniSettingsRetentionError::LockedAfterFirstFrame);
        }
        if unsafe { (*self.raw).SettingsLoaded } {
            return Err(IniSettingsRetentionError::LockedAfterSettingsLoad);
        }

        unsafe {
            let platform_io = self.platform_io_ptr("Context::set_ini_settings_retention()");
            let io = self.io_ptr("Context::set_ini_settings_retention()");

            // Clear the dependent field first. Every validation and pointer lookup above occurs
            // before mutation, then this sequence reaches the requested state without exposing
            // automatic discard alongside an incompatible date or save flag.
            (*io).ConfigIniSettingsAutoDiscardMonths = 0;
            (*platform_io).Platform_SessionDate = session_date;
            (*io).ConfigIniSettingsSaveLastUsedDate = save_last_used_date;
            (*io).ConfigIniSettingsAutoDiscardMonths = auto_discard_months;
        }
        Ok(())
    }

    /// Sets the INI filename for settings persistence
    ///
    /// # Errors
    ///
    /// Returns an error if the filename contains null bytes
    pub fn set_ini_filename<P: Into<PathBuf>>(
        &mut self,
        filename: Option<P>,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();

        self.ini_filename = match filename {
            Some(f) => Some(f.into().to_string_lossy().to_cstring_safe()?),
            None => None,
        };

        unsafe {
            let io = self.io_ptr("Context::set_ini_filename()");
            let ptr = self
                .ini_filename
                .as_ref()
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            (*io).IniFilename = ptr;
        }
        Ok(())
    }

    // removed legacy set_ini_filename_or_panic (use set_ini_filename())

    /// Sets the log filename
    ///
    /// # Errors
    ///
    /// Returns an error if the filename contains null bytes
    pub fn set_log_filename<P: Into<PathBuf>>(
        &mut self,
        filename: Option<P>,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();

        self.log_filename = match filename {
            Some(f) => Some(f.into().to_string_lossy().to_cstring_safe()?),
            None => None,
        };

        unsafe {
            let io = self.io_ptr("Context::set_log_filename()");
            let ptr = self
                .log_filename
                .as_ref()
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            (*io).LogFilename = ptr;
        }
        Ok(())
    }

    // removed legacy set_log_filename_or_panic (use set_log_filename())

    /// Sets the platform name
    ///
    /// # Errors
    ///
    /// Returns an error if the name contains null bytes
    pub fn set_platform_name<S: Into<String>>(
        &mut self,
        name: Option<S>,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();

        self.platform_name = match name {
            Some(n) => Some(n.into().to_cstring_safe()?),
            None => None,
        };

        unsafe {
            let io = self.io_ptr("Context::set_platform_name()");
            let ptr = self
                .platform_name
                .as_ref()
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            (*io).BackendPlatformName = ptr;
        }
        Ok(())
    }

    // removed legacy set_platform_name_or_panic (use set_platform_name())

    /// Sets the renderer name
    ///
    /// # Errors
    ///
    /// Returns an error if the name contains null bytes
    pub fn set_renderer_name<S: Into<String>>(
        &mut self,
        name: Option<S>,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();

        self.renderer_name = match name {
            Some(n) => Some(n.into().to_cstring_safe()?),
            None => None,
        };

        unsafe {
            let io = self.io_ptr("Context::set_renderer_name()");
            let ptr = self
                .renderer_name
                .as_ref()
                .map(|s| s.as_ptr())
                .unwrap_or(ptr::null());
            (*io).BackendRendererName = ptr;
        }
        Ok(())
    }

    // removed legacy set_renderer_name_or_panic (use set_renderer_name())

    /// Loads settings from a string slice containing settings in .Ini file format
    #[doc(alias = "LoadIniSettingsFromMemory")]
    pub fn load_ini_settings(&mut self, data: &str) {
        let _guard = CTX_MUTEX.lock();
        unsafe {
            with_bound_context(self.raw, || {
                sys::igLoadIniSettingsFromMemory(data.as_ptr() as *const _, data.len());
            });
        }
    }

    /// Saves settings to a mutable string buffer in .Ini file format
    #[doc(alias = "SaveIniSettingsToMemory")]
    pub fn save_ini_settings(&mut self, buf: &mut String) {
        let _guard = CTX_MUTEX.lock();
        unsafe {
            with_bound_context(self.raw, || {
                let mut out_ini_size: usize = 0;
                let data_ptr = sys::igSaveIniSettingsToMemory(&mut out_ini_size as *mut usize);
                if data_ptr.is_null() || out_ini_size == 0 {
                    return;
                }

                let mut bytes = std::slice::from_raw_parts(data_ptr as *const u8, out_ini_size);
                if bytes.last() == Some(&0) {
                    bytes = &bytes[..bytes.len().saturating_sub(1)];
                }
                buf.push_str(&String::from_utf8_lossy(bytes));
            });
        }
    }

    /// Loads settings from a `.ini` file on disk.
    ///
    /// This is a convenience wrapper over `ImGui::LoadIniSettingsFromDisk`.
    ///
    /// Note: this is not available on `wasm32` targets.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(alias = "LoadIniSettingsFromDisk")]
    pub fn load_ini_settings_from_disk<P: Into<PathBuf>>(
        &mut self,
        filename: P,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();
        let cstr = filename.into().to_string_lossy().to_cstring_safe()?;
        unsafe {
            with_bound_context(self.raw, || {
                sys::igLoadIniSettingsFromDisk(cstr.as_ptr());
            });
        }
        Ok(())
    }

    /// Saves settings to a `.ini` file on disk.
    ///
    /// This is a convenience wrapper over `ImGui::SaveIniSettingsToDisk`.
    ///
    /// Note: this is not available on `wasm32` targets.
    #[cfg(not(target_arch = "wasm32"))]
    #[doc(alias = "SaveIniSettingsToDisk")]
    pub fn save_ini_settings_to_disk<P: Into<PathBuf>>(
        &mut self,
        filename: P,
    ) -> crate::error::ImGuiResult<()> {
        use crate::error::SafeStringConversion;
        let _guard = CTX_MUTEX.lock();
        let cstr = filename.into().to_string_lossy().to_cstring_safe()?;
        unsafe {
            with_bound_context(self.raw, || {
                sys::igSaveIniSettingsToDisk(cstr.as_ptr());
            });
        }
        Ok(())
    }
}


