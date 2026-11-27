//! A safe wrapper around poppler-glib (feature "pdf"), shared by the PDF reader
//! and the LaTeX preview: open a document, read its metadata, outline and page
//! labels, render pages with cairo (on screen and for printing), find and
//! select text and read links. Every raw pointer is owned by a value that frees
//! it on drop; nothing raw leaves this module.
//!
//! Coordinates: every rectangle and point taken or returned is in PDF points
//! (1/72 inch) with the origin at the top left of the page as it is displayed,
//! i.e. with the page's own `/Rotate` applied, exactly as [`Page::render`]
//! draws it and [`Page::size`] measures it.
//!
//! Documents and pages are neither `Send` nor `Sync`: a thread that renders in
//! the background opens its own [`Document`].

use std::ffi::{c_char, c_double, c_int, c_uint, c_void, CStr, CString};
use std::path::Path;

use gtk::{cairo, glib};
use glib::translate::from_glib_full;

#[repr(C)]
struct RawDocument {
    _private: [u8; 0],
}

#[repr(C)]
struct RawPage {
    _private: [u8; 0],
}

#[repr(C)]
struct RawIndexIter {
    _private: [u8; 0],
}

/// A rectangle as poppler stores it (two corners).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct RawRectangle {
    x1: c_double,
    y1: c_double,
    x2: c_double,
    y2: c_double,
}

/// `PopplerDest`; the three trailing bit fields share one `guint`.
#[repr(C)]
struct RawDest {
    kind: c_int,
    page_num: c_int,
    left: c_double,
    bottom: c_double,
    right: c_double,
    top: c_double,
    zoom: c_double,
    named_dest: *mut c_char,
    changes: c_uint,
}

/// The fields every member of the `PopplerAction` union starts with.
#[repr(C)]
struct RawActionAny {
    kind: c_int,
    title: *mut c_char,
}

/// `PopplerActionGotoDest`, `PopplerActionUri`, `PopplerActionNamed`,
/// `PopplerActionLaunch` and `PopplerActionGotoRemote` share this layout:
/// type, title and then one or two pointers.
#[repr(C)]
struct RawActionWithPointers {
    kind: c_int,
    title: *mut c_char,
    first: *mut c_void,
    second: *mut c_void,
}

#[repr(C)]
struct RawLinkMapping {
    area: RawRectangle,
    action: *mut RawActionAny,
}

// PopplerActionType
const ACTION_GOTO_DEST: c_int = 2;
const ACTION_GOTO_REMOTE: c_int = 3;
const ACTION_LAUNCH: c_int = 4;
const ACTION_URI: c_int = 5;
const ACTION_NAMED: c_int = 6;
// PopplerDestType
const DEST_XYZ: c_int = 1;
const DEST_FITH: c_int = 3;
const DEST_FITBH: c_int = 7;
const DEST_NAMED: c_int = 9;
/// Bit of `change_top` in `PopplerDest` (bit fields are allocated from the
/// least significant bit on the little-endian targets the apps are built for).
const DEST_CHANGE_TOP: c_uint = 1 << 1;
/// POPPLER_ERROR_ENCRYPTED in the poppler error domain.
const ERROR_ENCRYPTED: c_int = 1;
/// Limits for hostile outlines (deep nesting, huge item counts).
const OUTLINE_MAX_DEPTH: usize = 32;
const OUTLINE_MAX_ITEMS: usize = 20_000;

extern "C" {
    fn poppler_error_quark() -> glib::ffi::GQuark;
    fn poppler_document_new_from_file(
        uri: *const c_char,
        password: *const c_char,
        error: *mut *mut glib::ffi::GError,
    ) -> *mut RawDocument;
    fn poppler_document_get_n_pages(document: *mut RawDocument) -> c_int;
    fn poppler_document_get_page(document: *mut RawDocument, index: c_int) -> *mut RawPage;
    fn poppler_document_get_title(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_author(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_subject(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_keywords(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_creator(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_producer(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_pdf_version_string(document: *mut RawDocument) -> *mut c_char;
    fn poppler_document_get_creation_date_time(
        document: *mut RawDocument,
    ) -> *mut glib::ffi::GDateTime;
    fn poppler_document_get_modification_date_time(
        document: *mut RawDocument,
    ) -> *mut glib::ffi::GDateTime;
    fn poppler_document_is_linearized(document: *mut RawDocument) -> glib::ffi::gboolean;
    fn poppler_document_find_dest(document: *mut RawDocument, name: *const c_char)
        -> *mut RawDest;
    fn poppler_index_iter_new(document: *mut RawDocument) -> *mut RawIndexIter;
    fn poppler_index_iter_get_child(parent: *mut RawIndexIter) -> *mut RawIndexIter;
    fn poppler_index_iter_is_open(iter: *mut RawIndexIter) -> glib::ffi::gboolean;
    fn poppler_index_iter_get_action(iter: *mut RawIndexIter) -> *mut RawActionAny;
    fn poppler_index_iter_next(iter: *mut RawIndexIter) -> glib::ffi::gboolean;
    fn poppler_index_iter_free(iter: *mut RawIndexIter);
    fn poppler_action_free(action: *mut RawActionAny);
    fn poppler_dest_free(dest: *mut RawDest);
    fn poppler_page_get_size(page: *mut RawPage, width: *mut c_double, height: *mut c_double);
    fn poppler_page_get_index(page: *mut RawPage) -> c_int;
    fn poppler_page_get_label(page: *mut RawPage) -> *mut c_char;
    fn poppler_page_get_duration(page: *mut RawPage) -> c_double;
    fn poppler_page_render(page: *mut RawPage, cairo: *mut c_void);
    fn poppler_page_render_for_printing(page: *mut RawPage, cairo: *mut c_void);
    fn poppler_page_find_text_with_options(
        page: *mut RawPage,
        text: *const c_char,
        options: c_uint,
    ) -> *mut glib::ffi::GList;
    fn poppler_page_get_text(page: *mut RawPage) -> *mut c_char;
    fn poppler_page_get_text_for_area(page: *mut RawPage, area: *mut RawRectangle) -> *mut c_char;
    fn poppler_page_get_selected_text(
        page: *mut RawPage,
        style: c_int,
        selection: *mut RawRectangle,
    ) -> *mut c_char;
    fn poppler_page_get_selected_region(
        page: *mut RawPage,
        scale: c_double,
        style: c_int,
        selection: *mut RawRectangle,
    ) -> *mut cairo::ffi::cairo_region_t;
    fn poppler_page_get_link_mapping(page: *mut RawPage) -> *mut glib::ffi::GList;
    fn poppler_page_free_link_mapping(list: *mut glib::ffi::GList);
    fn poppler_rectangle_free(rectangle: *mut RawRectangle);
}

/// Take a newly allocated C string (freed with g_free); `None` for null or blank.
///
/// # Safety
/// `raw` is null or a NUL-terminated string allocated by glib that nobody else frees.
unsafe fn take_string(raw: *mut c_char) -> Option<String> {
    if raw.is_null() {
        return None;
    }
    let text = CStr::from_ptr(raw).to_string_lossy().into_owned();
    glib::ffi::g_free(raw as *mut _);
    (!text.trim().is_empty()).then_some(text)
}

/// Copy a C string owned by someone else.
///
/// # Safety
/// `raw` is null or a valid NUL-terminated string.
unsafe fn copy_string(raw: *const c_char) -> Option<String> {
    (!raw.is_null()).then(|| CStr::from_ptr(raw).to_string_lossy().into_owned())
}

pub enum OpenError {
    /// The document is encrypted and the password was missing or wrong.
    Password,
    Other(String),
}

impl std::fmt::Display for OpenError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Password => f.write_str("password required"),
            Self::Other(message) => f.write_str(message),
        }
    }
}

/// A rectangle in points, origin at the top left of the displayed page.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn contains(&self, x: f64, y: f64) -> bool {
        x >= self.x && x <= self.x + self.width && y >= self.y && y <= self.y + self.height
    }

    /// From poppler's corners with the origin at the bottom left.
    fn from_bottom_left(r: &RawRectangle, page_height: f64) -> Self {
        let (top, bottom) = (r.y1.max(r.y2), r.y1.min(r.y2));
        Self {
            x: r.x1.min(r.x2),
            y: page_height - top,
            width: (r.x2 - r.x1).abs(),
            height: top - bottom,
        }
    }

    fn to_raw(self) -> RawRectangle {
        RawRectangle {
            x1: self.x,
            y1: self.y,
            x2: self.x + self.width,
            y2: self.y + self.height,
        }
    }
}

/// Where a link or outline entry leads inside the document.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Destination {
    /// Page index, starting at 0.
    pub page: usize,
    /// Points from the top of the page that should be at the top of the view.
    pub top: Option<f64>,
}

/// What activating a link or outline entry does.
#[derive(Clone, Debug, PartialEq)]
pub enum Target {
    /// A place in this document.
    Page(Destination),
    /// An external address (http, mailto, file, …); callers decide what is safe to open.
    Uri(String),
    /// A predefined action such as "NextPage", "PrevPage", "FirstPage", "LastPage".
    Named(String),
    /// A place in another PDF file (the file name as written in the document).
    Remote(String),
    /// Start a program or open a file (never done by the ACO apps).
    Launch(String),
    /// Anything else (JavaScript, media, forms) or a broken destination.
    Other,
}

pub struct Link {
    pub area: Rect,
    pub target: Target,
}

/// One entry of the document outline (table of contents).
pub struct OutlineItem {
    pub title: String,
    pub target: Target,
    /// Whether the document wants the entry expanded.
    pub open: bool,
    pub children: Vec<OutlineItem>,
}

/// The document information, as poppler reads it (Info dictionary and XMP).
#[derive(Clone, Debug, Default)]
pub struct Metadata {
    pub title: Option<String>,
    pub author: Option<String>,
    pub subject: Option<String>,
    pub keywords: Option<String>,
    pub creator: Option<String>,
    pub producer: Option<String>,
    pub created: Option<glib::DateTime>,
    pub modified: Option<glib::DateTime>,
    /// For example "PDF-1.7".
    pub version: Option<String>,
    pub linearized: bool,
}

/// Search options of [`Page::find_with`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FindOptions {
    pub case_sensitive: bool,
    pub whole_words: bool,
    /// Ignore accents and umlauts (only for plain ASCII search terms).
    pub ignore_diacritics: bool,
}

impl FindOptions {
    fn flags(self) -> c_uint {
        u32::from(self.case_sensitive)
            | u32::from(self.whole_words) << 2
            | u32::from(self.ignore_diacritics) << 3
    }
}

/// The smallest unit a text selection grows by.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SelectionStyle {
    #[default]
    Glyph,
    Word,
    Line,
}

impl SelectionStyle {
    fn raw(self) -> c_int {
        match self {
            Self::Glyph => 0,
            Self::Word => 1,
            Self::Line => 2,
        }
    }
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
            if error.is_null() {
                return Err(OpenError::Other("unknown error".into()));
            }
            // SAFETY: on failure poppler set a GError; read it, then take ownership.
            let encrypted = unsafe {
                (*error).domain == poppler_error_quark() && (*error).code == ERROR_ENCRYPTED
            };
            let error: glib::Error = unsafe { from_glib_full(error) };
            return Err(if encrypted {
                OpenError::Password
            } else {
                OpenError::Other(error.message().to_owned())
            });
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
        // SAFETY: returns a newly allocated string or null.
        unsafe { take_string(poppler_document_get_title(self.0)) }
    }

    pub fn metadata(&self) -> Metadata {
        let date = |raw: *mut glib::ffi::GDateTime| -> Option<glib::DateTime> {
            // SAFETY: a new reference or null.
            (!raw.is_null()).then(|| unsafe { from_glib_full(raw) })
        };
        // SAFETY: every getter returns newly allocated data (or null) that we own.
        unsafe {
            Metadata {
                title: self.title(),
                author: take_string(poppler_document_get_author(self.0)),
                subject: take_string(poppler_document_get_subject(self.0)),
                keywords: take_string(poppler_document_get_keywords(self.0)),
                creator: take_string(poppler_document_get_creator(self.0)),
                producer: take_string(poppler_document_get_producer(self.0)),
                created: date(poppler_document_get_creation_date_time(self.0)),
                modified: date(poppler_document_get_modification_date_time(self.0)),
                version: take_string(poppler_document_get_pdf_version_string(self.0)),
                linearized: poppler_document_is_linearized(self.0) != 0,
            }
        }
    }

    /// The destination stored under `name` (named destinations).
    pub fn find_destination(&self, name: &str) -> Option<Destination> {
        let name = CString::new(name).ok()?;
        // SAFETY: returns a new dest or null; freed below.
        unsafe {
            let dest = poppler_document_find_dest(self.0, name.as_ptr());
            if dest.is_null() {
                return None;
            }
            let found = self.destination(&*dest, 0);
            poppler_dest_free(dest);
            found
        }
    }

    /// The outline (table of contents); empty when the document has none.
    pub fn outline(&self) -> Vec<OutlineItem> {
        let mut budget = OUTLINE_MAX_ITEMS;
        // SAFETY: the iterator is null or new and freed after the walk.
        unsafe {
            let iter = poppler_index_iter_new(self.0);
            if iter.is_null() {
                return Vec::new();
            }
            let items = self.walk_outline(iter, 0, &mut budget);
            poppler_index_iter_free(iter);
            items
        }
    }

    /// # Safety
    /// `iter` is a live index iterator of this document.
    unsafe fn walk_outline(
        &self,
        iter: *mut RawIndexIter,
        depth: usize,
        budget: &mut usize,
    ) -> Vec<OutlineItem> {
        let mut items = Vec::new();
        loop {
            if *budget == 0 {
                break;
            }
            *budget -= 1;
            let action = poppler_index_iter_get_action(iter);
            let (title, target) = if action.is_null() {
                (String::new(), Target::Other)
            } else {
                let title = copy_string((*action).title).unwrap_or_default();
                let target = self.target(action);
                poppler_action_free(action);
                (title, target)
            };
            let mut children = Vec::new();
            if depth < OUTLINE_MAX_DEPTH {
                let child = poppler_index_iter_get_child(iter);
                if !child.is_null() {
                    children = self.walk_outline(child, depth + 1, budget);
                    poppler_index_iter_free(child);
                }
            }
            items.push(OutlineItem {
                title: title.trim().to_owned(),
                target,
                open: poppler_index_iter_is_open(iter) != 0,
                children,
            });
            if poppler_index_iter_next(iter) == 0 {
                break;
            }
        }
        items
    }

    /// What an action does, copied out of poppler's structures.
    ///
    /// # Safety
    /// `action` points to a live `PopplerAction`.
    unsafe fn target(&self, action: *mut RawActionAny) -> Target {
        let kind = (*action).kind;
        let full = &*(action as *const RawActionWithPointers);
        match kind {
            ACTION_GOTO_DEST => {
                let dest = full.first as *const RawDest;
                if dest.is_null() {
                    return Target::Other;
                }
                let dest = &*dest;
                let found = if dest.kind == DEST_NAMED {
                    copy_string(dest.named_dest).and_then(|name| self.find_destination(&name))
                } else {
                    self.destination(dest, 0)
                };
                found.map_or(Target::Other, Target::Page)
            }
            ACTION_URI => copy_string(full.first as *const c_char)
                .map_or(Target::Other, Target::Uri),
            ACTION_NAMED => copy_string(full.first as *const c_char)
                .map_or(Target::Other, Target::Named),
            ACTION_LAUNCH => copy_string(full.first as *const c_char)
                .map_or(Target::Other, Target::Launch),
            ACTION_GOTO_REMOTE => copy_string(full.first as *const c_char)
                .map_or(Target::Other, Target::Remote),
            _ => Target::Other,
        }
    }

    /// A resolved destination; `depth` guards against named destinations that
    /// point to themselves.
    fn destination(&self, dest: &RawDest, depth: usize) -> Option<Destination> {
        if dest.kind == DEST_NAMED {
            if depth > 2 {
                return None;
            }
            // SAFETY: named_dest is null or a string owned by `dest`.
            let name = unsafe { copy_string(dest.named_dest) }?;
            let name = CString::new(name).ok()?;
            // SAFETY: as in find_destination.
            return unsafe {
                let next = poppler_document_find_dest(self.0, name.as_ptr());
                if next.is_null() {
                    return None;
                }
                let found = self.destination(&*next, depth + 1);
                poppler_dest_free(next);
                found
            };
        }
        // poppler counts pages from 1 here; 0 means "unknown".
        let page = usize::try_from(dest.page_num).ok()?.checked_sub(1)?;
        if page >= usize::try_from(self.pages()).unwrap_or(0) {
            return None;
        }
        let has_top = matches!(dest.kind, DEST_XYZ | DEST_FITH | DEST_FITBH)
            && dest.changes & DEST_CHANGE_TOP != 0;
        let top = has_top
            .then(|| self.page(page as i32).map(|p| p.size().1))
            .flatten()
            .map(|height| (height - dest.top).clamp(0.0, height));
        Some(Destination { page, top })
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
    /// Size in points (1/72 inch), with the page's own rotation applied.
    pub fn size(&self) -> (f64, f64) {
        let (mut w, mut h) = (0.0, 0.0);
        // SAFETY: self.0 is a live page; poppler writes both values.
        unsafe { poppler_page_get_size(self.0, &mut w, &mut h) };
        (w, h)
    }

    /// The page index, starting at 0.
    pub fn index(&self) -> i32 {
        // SAFETY: self.0 is a live page.
        unsafe { poppler_page_get_index(self.0) }
    }

    /// The page label ("iv", "A-3", "17"), when the document defines one.
    pub fn label(&self) -> Option<String> {
        // SAFETY: returns a newly allocated string or null.
        unsafe { take_string(poppler_page_get_label(self.0)) }
    }

    /// How long a presentation shows the page, in seconds.
    pub fn duration(&self) -> Option<f64> {
        // SAFETY: self.0 is a live page.
        let seconds = unsafe { poppler_page_get_duration(self.0) };
        (seconds > 0.0).then_some(seconds)
    }

    /// Draw the page at 1 point = 1 unit of `cr` (scale the context first).
    pub fn render(&self, cr: &cairo::Context) {
        // SAFETY: the cairo context is valid for the duration of the call.
        unsafe { poppler_page_render(self.0, cr.to_raw_none() as *mut c_void) }
    }

    /// Like [`render`](Self::render), for printing (print annotations only, no
    /// links or widgets meant for the screen).
    pub fn render_for_printing(&self, cr: &cairo::Context) {
        // SAFETY: the cairo context is valid for the duration of the call.
        unsafe { poppler_page_render_for_printing(self.0, cr.to_raw_none() as *mut c_void) }
    }

    /// Where `text` occurs (case-insensitive), as (x, y, width, height).
    pub fn find(&self, text: &str) -> Vec<(f64, f64, f64, f64)> {
        self.find_with(text, FindOptions::default())
            .into_iter()
            .map(|r| (r.x, r.y, r.width, r.height))
            .collect()
    }

    /// Where `text` occurs, in reading order.
    pub fn find_with(&self, text: &str, options: FindOptions) -> Vec<Rect> {
        let Ok(needle) = CString::new(text) else {
            return Vec::new();
        };
        if text.is_empty() {
            return Vec::new();
        }
        let height = self.size().1;
        let mut found = Vec::new();
        // SAFETY: poppler returns a GList of newly allocated rectangles that we free.
        unsafe {
            let list =
                poppler_page_find_text_with_options(self.0, needle.as_ptr(), options.flags());
            let mut node = list;
            while !node.is_null() {
                let rect = (*node).data as *mut RawRectangle;
                if !rect.is_null() {
                    found.push(Rect::from_bottom_left(&*rect, height));
                    poppler_rectangle_free(rect);
                }
                node = (*node).next;
            }
            glib::ffi::g_list_free(list);
        }
        found
    }

    /// All text of the page in reading order.
    pub fn text(&self) -> String {
        // SAFETY: returns a newly allocated string or null.
        unsafe { take_string(poppler_page_get_text(self.0)) }.unwrap_or_default()
    }

    /// The text inside `area`.
    pub fn text_in(&self, area: Rect) -> String {
        let mut raw = area.to_raw();
        // SAFETY: `raw` lives for the call; the result is newly allocated or null.
        unsafe { take_string(poppler_page_get_text_for_area(self.0, &mut raw)) }
            .unwrap_or_default()
    }

    /// The text a selection from `start` to `end` (in reading order) covers.
    pub fn selected_text(&self, start: (f64, f64), end: (f64, f64), style: SelectionStyle) -> String {
        let mut raw = RawRectangle { x1: start.0, y1: start.1, x2: end.0, y2: end.1 };
        // SAFETY: `raw` lives for the call; the result is newly allocated or null.
        unsafe { take_string(poppler_page_get_selected_text(self.0, style.raw(), &mut raw)) }
            .unwrap_or_default()
    }

    /// The highlighted areas of a selection from `start` to `end`.
    pub fn selection(&self, start: (f64, f64), end: (f64, f64), style: SelectionStyle) -> Vec<Rect> {
        // poppler returns whole device pixels at `scale`; ask for quarter points.
        const SCALE: f64 = 4.0;
        let mut raw = RawRectangle { x1: start.0, y1: start.1, x2: end.0, y2: end.1 };
        // SAFETY: `raw` lives for the call; the region is new and owned by `region`.
        let region = unsafe {
            let ptr = poppler_page_get_selected_region(self.0, SCALE, style.raw(), &mut raw);
            if ptr.is_null() {
                return Vec::new();
            }
            cairo::Region::from_raw_full(ptr)
        };
        (0..region.num_rectangles())
            .map(|i| {
                let r = region.rectangle(i);
                Rect {
                    x: f64::from(r.x()) / SCALE,
                    y: f64::from(r.y()) / SCALE,
                    width: f64::from(r.width()) / SCALE,
                    height: f64::from(r.height()) / SCALE,
                }
            })
            .collect()
    }

    /// The links on the page, with their areas and targets.
    pub fn links(&self, document: &Document) -> Vec<Link> {
        let height = self.size().1;
        let mut links = Vec::new();
        // SAFETY: the list and its mappings are owned by us until freed below;
        // everything needed is copied out before.
        unsafe {
            let list = poppler_page_get_link_mapping(self.0);
            let mut node = list;
            while !node.is_null() {
                let mapping = (*node).data as *const RawLinkMapping;
                if !mapping.is_null() && !(*mapping).action.is_null() {
                    links.push(Link {
                        area: Rect::from_bottom_left(&(*mapping).area, height),
                        target: document.target((*mapping).action),
                    });
                }
                node = (*node).next;
            }
            poppler_page_free_link_mapping(list);
        }
        links
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        // SAFETY: we own one reference.
        unsafe { glib::gobject_ffi::g_object_unref(self.0 as *mut _) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A small PDF written by hand: two 200 × 300 pt pages (the second with
    /// /Rotate 90), text, a URI link and an internal link, an outline with a
    /// named destination, page labels and an Info dictionary.
    fn sample() -> Vec<u8> {
        let content = "BT /F1 20 Tf 20 250 Td (Hello World) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R /Outlines 8 0 R /Names << /Dests 12 0 R >> \
             /PageLabels << /Nums [0 << /S /r >> 1 << /S /D >>] >> >>"
                .to_owned(),
            "<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Resources << /Font << /F1 5 0 R >> >> \
             /Contents 6 0 R /Annots [7 0 R 13 0 R] >>"
                .to_owned(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Rotate 90 \
             /Resources << /Font << /F1 5 0 R >> >> /Contents 6 0 R >>"
                .to_owned(),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_owned(),
            format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
            "<< /Type /Annot /Subtype /Link /Rect [10 10 60 40] /Border [0 0 0] \
             /A << /S /URI /URI (https://example.org/) >> >>"
                .to_owned(),
            "<< /Type /Outlines /First 9 0 R /Last 10 0 R /Count 2 >>".to_owned(),
            "<< /Title (Kapitel 1) /Parent 8 0 R /Next 10 0 R /Dest [3 0 R /Fit] \
             /First 11 0 R /Last 11 0 R /Count 1 >>"
                .to_owned(),
            "<< /Title (Kapitel 2) /Parent 8 0 R /Prev 9 0 R /Dest (zwei) >>".to_owned(),
            "<< /Title (Abschnitt) /Parent 9 0 R /A << /S /URI /URI (https://example.org/a) >> >>"
                .to_owned(),
            "<< /Names [(zwei) [4 0 R /XYZ 0 100 0]] >>".to_owned(),
            "<< /Type /Annot /Subtype /Link /Rect [100 10 150 40] /Border [0 0 0] \
             /Dest [4 0 R /XYZ 0 250 0] >>"
                .to_owned(),
            "<< /Title <FEFF00500072006100FC00660075006E0067> /Author (Ich) /Subject (Thema) \
             /Keywords (a, b) /Creator (Hand) /Producer (Test) /CreationDate (D:20240102030405+01'00') >>"
                .to_owned(),
        ];
        let mut out = b"%PDF-1.7\n".to_vec();
        let mut offsets = Vec::new();
        for (i, body) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend(format!("{} 0 obj\n{body}\nendobj\n", i + 1).bytes());
        }
        let xref = out.len();
        out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).bytes());
        for offset in offsets {
            out.extend(format!("{offset:010} 00000 n \n").bytes());
        }
        out.extend(
            format!(
                "trailer\n<< /Size {} /Root 1 0 R /Info 14 0 R >>\nstartxref\n{xref}\n%%EOF\n",
                objects.len() + 1
            )
            .bytes(),
        );
        out
    }

    fn open_sample() -> (Document, std::path::PathBuf) {
        let path = std::env::temp_dir().join(format!("aco-common-pdf-{}.pdf", std::process::id()));
        std::fs::write(&path, sample()).unwrap();
        let document = Document::open(&path, None).ok().expect("sample opens");
        (document, path)
    }

    #[test]
    fn reads_pages_sizes_and_labels() {
        let (doc, path) = open_sample();
        assert_eq!(doc.pages(), 2);
        let first = doc.page(0).unwrap();
        assert_eq!(first.size(), (200.0, 300.0));
        assert_eq!(doc.page(1).unwrap().size(), (300.0, 200.0), "own /Rotate applied");
        assert_eq!(first.label().as_deref(), Some("i"));
        assert_eq!(doc.page(1).unwrap().label().as_deref(), Some("1"));
        assert_eq!(first.index(), 0);
        assert!(doc.page(2).is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn finds_and_selects_text_from_the_top_left() {
        let (doc, path) = open_sample();
        let page = doc.page(0).unwrap();
        let found = page.find_with("hello", FindOptions::default());
        assert_eq!(found.len(), 1);
        let hit = found[0];
        // Baseline at 250 pt from the bottom = 50 pt from the top.
        assert!(hit.x > 15.0 && hit.x < 25.0, "{hit:?}");
        assert!(hit.y > 25.0 && hit.y < 52.0 && hit.y + hit.height > 45.0, "{hit:?}");
        assert!(page
            .find_with("hello", FindOptions { case_sensitive: true, ..Default::default() })
            .is_empty());
        assert_eq!(page.find("World").len(), 1);
        assert!(page.text().contains("Hello World"));
        let middle = hit.y + hit.height / 2.0;
        let selected = page.selected_text((0.0, middle), (200.0, middle), SelectionStyle::Line);
        assert!(selected.contains("Hello World"), "{selected:?}");
        let rects = page.selection((hit.x, middle), (hit.x + hit.width, middle), SelectionStyle::Word);
        assert!(!rects.is_empty());
        assert!(rects.iter().any(|r| r.contains(hit.x + 1.0, middle)), "{rects:?} vs {hit:?}");
        assert!(page.text_in(Rect { x: 0.0, y: 0.0, width: 200.0, height: 100.0 }).contains("Hello"));
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn reads_links_with_top_left_areas() {
        let (doc, path) = open_sample();
        let mut links = doc.page(0).unwrap().links(&doc);
        links.sort_by(|a, b| a.area.x.total_cmp(&b.area.x));
        assert_eq!(links.len(), 2);
        assert_eq!(links[0].area, Rect { x: 10.0, y: 260.0, width: 50.0, height: 30.0 });
        assert_eq!(links[0].target, Target::Uri("https://example.org/".into()));
        // XYZ top 250 on a page 200 pt high (rotated): 0 from the top after clamping.
        match links[1].target {
            Target::Page(Destination { page: 1, .. }) => {}
            ref other => panic!("unexpected {other:?}"),
        }
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn reads_outline_and_named_destinations() {
        let (doc, path) = open_sample();
        let outline = doc.outline();
        assert_eq!(outline.len(), 2);
        assert_eq!(outline[0].title, "Kapitel 1");
        assert_eq!(outline[0].target, Target::Page(Destination { page: 0, top: None }));
        assert_eq!(outline[0].children.len(), 1);
        assert_eq!(outline[0].children[0].target, Target::Uri("https://example.org/a".into()));
        match outline[1].target {
            Target::Page(Destination { page: 1, top: Some(top) }) => assert_eq!(top, 100.0),
            ref other => panic!("unexpected {other:?}"),
        }
        assert_eq!(doc.find_destination("zwei").map(|d| d.page), Some(1));
        assert!(doc.find_destination("nichts").is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn reads_metadata() {
        let (doc, path) = open_sample();
        let meta = doc.metadata();
        assert_eq!(meta.title.as_deref(), Some("Prüfung"));
        assert_eq!(meta.author.as_deref(), Some("Ich"));
        assert_eq!(meta.subject.as_deref(), Some("Thema"));
        assert_eq!(meta.keywords.as_deref(), Some("a, b"));
        assert_eq!(meta.creator.as_deref(), Some("Hand"));
        assert_eq!(meta.producer.as_deref(), Some("Test"));
        assert_eq!(meta.version.as_deref(), Some("PDF-1.7"));
        let created = meta.created.expect("creation date");
        assert_eq!((created.year(), created.month(), created.day_of_month()), (2024, 1, 2));
        assert!(meta.modified.is_none());
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn reports_missing_files() {
        match Document::open(Path::new("/nonexistent/x.pdf"), None) {
            Err(OpenError::Other(_)) => {}
            _ => panic!("expected an error"),
        }
    }
}
