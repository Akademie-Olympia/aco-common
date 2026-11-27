//! A minimal, safe wrapper around poppler-glib (feature "pdf"), shared by the
//! PDF reader and the LaTeX preview: open a document, count and size pages,
//! render a page with cairo and find text. Every raw pointer is owned by a value
//! that unrefs it on drop.

use std::ffi::{c_char, c_double, c_int, c_void, CStr, CString};
use std::path::Path;

use gtk::glib;

#[repr(C)]
struct RawDocument {
    _private: [u8; 0],
}

#[repr(C)]
struct RawPage {
    _private: [u8; 0],
}

/// A rectangle in PDF points, origin at the bottom left of the page.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
struct RawRectangle {
    x1: c_double,
    y1: c_double,
    x2: c_double,
    y2: c_double,
}

extern "C" {
    fn poppler_document_new_from_file(
        uri: *const c_char,
        password: *const c_char,
        error: *mut *mut glib::ffi::GError,
    ) -> *mut RawDocument;
    fn poppler_document_get_n_pages(document: *mut RawDocument) -> c_int;
    fn poppler_document_get_page(document: *mut RawDocument, index: c_int) -> *mut RawPage;
    fn poppler_document_get_title(document: *mut RawDocument) -> *mut c_char;
    fn poppler_page_get_size(page: *mut RawPage, width: *mut c_double, height: *mut c_double);
    fn poppler_page_render(page: *mut RawPage, cairo: *mut c_void);
    fn poppler_page_find_text(page: *mut RawPage, text: *const c_char) -> *mut glib::ffi::GList;
    fn poppler_rectangle_free(rectangle: *mut RawRectangle);
}

pub enum OpenError {
    /// The document is encrypted and the password was missing or wrong.
    Password,
    Other(String),
}

pub struct Document(*mut RawDocument);

impl Document {
    pub fn open(path: &Path, password: Option<&str>) -> Result<Self, OpenError> {
        let uri = glib::filename_to_uri(path, None).map_err(|e| OpenError::Other(e.to_string()))?;
        let uri = CString::new(uri.as_str()).map_err(|e| OpenError::Other(e.to_string()))?;
        let password = password.map(|p| CString::new(p).unwrap_or_default());
        let mut error: *mut glib::ffi::GError = std::ptr::null_mut();
        // SAFETY: valid C strings; poppler returns a new reference or sets `error`.
        let raw = unsafe {
            poppler_document_new_from_file(
                uri.as_ptr(),
                password.as_ref().map_or(std::ptr::null(), |p| p.as_ptr()),
                &mut error,
            )
        };
        if raw.is_null() {
            // SAFETY: on failure poppler set a GError, which we take ownership of.
            let error: glib::Error = unsafe { glib::translate::from_glib_full(error) };
            // POPPLER_ERROR_ENCRYPTED is code 1 in the poppler error domain.
            return Err(
                if error.message().to_lowercase().contains("encrypt")
                    || error.message().contains("password")
                {
                    OpenError::Password
                } else {
                    OpenError::Other(error.message().to_owned())
                },
            );
        }
        Ok(Self(raw))
    }

    pub fn pages(&self) -> i32 {
        // SAFETY: self.0 is a live document.
        unsafe { poppler_document_get_n_pages(self.0) }
    }

    pub fn page(&self, index: i32) -> Option<Page> {
        // SAFETY: index is checked by poppler; a null result means no page.
        let raw = unsafe { poppler_document_get_page(self.0, index) };
        (!raw.is_null()).then_some(Page(raw))
    }

    pub fn title(&self) -> Option<String> {
        // SAFETY: returns a newly allocated string or null; freed with g_free.
        unsafe {
            let raw = poppler_document_get_title(self.0);
            if raw.is_null() {
                return None;
            }
            let title = CStr::from_ptr(raw).to_string_lossy().into_owned();
            glib::ffi::g_free(raw as *mut _);
            (!title.trim().is_empty()).then_some(title)
        }
    }
}

impl Drop for Document {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { glib::gobject_ffi::g_object_unref(self.0 as *mut _) }
    }
}

pub struct Page(*mut RawPage);

impl Page {
    /// Size in points (1/72 inch).
    pub fn size(&self) -> (f64, f64) {
        let (mut w, mut h) = (0.0, 0.0);
        // SAFETY: self.0 is a live page; poppler writes both values.
        unsafe { poppler_page_get_size(self.0, &mut w, &mut h) };
        (w, h)
    }

    pub fn render(&self, cr: &gtk::cairo::Context) {
        // SAFETY: the cairo context is valid for the duration of the call.
        unsafe { poppler_page_render(self.0, cr.to_raw_none() as *mut c_void) }
    }

    /// Where `text` occurs, as (x, y, width, height) in points from the top left.
    pub fn find(&self, text: &str) -> Vec<(f64, f64, f64, f64)> {
        let Ok(needle) = CString::new(text) else {
            return Vec::new();
        };
        let height = self.size().1;
        let mut found = Vec::new();
        // SAFETY: poppler returns a GList of newly allocated rectangles that we free.
        unsafe {
            let list = poppler_page_find_text(self.0, needle.as_ptr());
            let mut node = list;
            while !node.is_null() {
                let rect = (*node).data as *mut RawRectangle;
                if !rect.is_null() {
                    let r = *rect;
                    found.push((r.x1, height - r.y2, r.x2 - r.x1, r.y2 - r.y1));
                    poppler_rectangle_free(rect);
                }
                node = (*node).next;
            }
            glib::ffi::g_list_free(list);
        }
        found
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { glib::gobject_ffi::g_object_unref(self.0 as *mut _) }
    }
}
