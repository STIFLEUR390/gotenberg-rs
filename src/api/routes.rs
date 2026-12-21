//! The form contract: which fields each `POST` route accepts.
//!
//! Generated from `docs/reference/openapi-gotenberg-9.yaml` (source of truth). A field
//! that is not listed here answers 400, exactly as Gotenberg does: nothing is ignored
//! silently. Regenerate this table when the vendored spec changes.

/// One `POST` route and the form fields it accepts.
#[derive(Debug)]
pub struct RouteSpec {
    pub path: &'static str,
    /// Every `multipart/form-data` field the route documents.
    pub fields: &'static [&'static str],
    /// Fields that must be present; a missing one answers 400.
    pub required: &'static [&'static str],
}

impl RouteSpec {
    pub fn accepts(&self, field: &str) -> bool {
        self.fields.contains(&field)
    }

    /// The upload fields Gotenberg reads as files rather than as text.
    pub fn is_upload_field(field: &str) -> bool {
        matches!(field, "files" | "archives")
    }
}

#[rustfmt::skip]
pub static ROUTES: &[RouteSpec] = &[
    RouteSpec {
        path: "/forms/chromium/convert/html",
        fields: &[
            "files", "stages", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "paperSize",
            "paperWidth", "paperHeight", "marginTop", "marginBottom", "marginLeft",
            "marginRight", "landscape", "preferCssPageSize", "scale", "printBackground",
            "singlePage", "nativePages", "nativeBookmarks", "nativeTaggedPdf"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/chromium/convert/markdown",
        fields: &[
            "files", "stages", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "paperSize",
            "paperWidth", "paperHeight", "marginTop", "marginBottom", "marginLeft",
            "marginRight", "landscape", "preferCssPageSize", "scale", "printBackground",
            "singlePage", "nativePages", "nativeBookmarks", "nativeTaggedPdf"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/chromium/convert/url",
        fields: &[
            "url", "stages", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "paperSize",
            "paperWidth", "paperHeight", "marginTop", "marginBottom", "marginLeft",
            "marginRight", "landscape", "preferCssPageSize", "scale", "printBackground",
            "singlePage", "nativePages", "nativeBookmarks", "nativeTaggedPdf"
        ],
        required: &["url"],
    },
    RouteSpec {
        path: "/forms/chromium/screenshot/html",
        fields: &[
            "files", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "format", "quality",
            "width", "height", "clip", "selector", "deviceScaleFactor", "optimizeForSpeed"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/chromium/screenshot/markdown",
        fields: &[
            "files", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "format", "quality",
            "width", "height", "clip", "selector", "deviceScaleFactor", "optimizeForSpeed"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/chromium/screenshot/url",
        fields: &[
            "url", "archives", "downloadFrom", "waitDelay", "waitForSelector",
            "waitForExpression", "waitForWindowStatus", "skipNetworkIdleEvent",
            "skipNetworkAlmostIdleEvent", "failOnHttpStatusCodes",
            "failOnResourceHttpStatusCodes", "ignoreResourceHttpStatusDomains",
            "failOnResourceLoadingFailed", "failOnConsoleExceptions",
            "failOnConsoleMessageTypes", "cookies", "extraHttpHeaders", "userAgent",
            "emulatedMediaType", "emulatedMediaFeatures", "omitBackground", "format", "quality",
            "width", "height", "clip", "selector", "deviceScaleFactor", "optimizeForSpeed"
        ],
        required: &["url"],
    },
    RouteSpec {
        path: "/forms/libreoffice/convert",
        fields: &[
            "files", "stages", "archives", "downloadFrom", "password", "locale", "paperSize",
            "paperWidth", "paperHeight", "landscape", "nativePages", "singlePage",
            "skipEmptyPages", "updateIndexes", "showTrackedChanges", "exportFormFields",
            "allowDuplicateFieldNames", "nativeBookmarks", "exportBookmarksToPdfDestination",
            "exportPlaceholders", "exportNotes", "exportNotesInMargin", "exportNotesPages",
            "exportOnlyNotesPages", "exportHiddenSlides", "useTransitionEffects",
            "convertOooTargetToPdfTarget", "exportLinksRelativeFsys",
            "addOriginalDocumentAsStream", "nativeQuality", "nativeLosslessImageCompression",
            "nativeReduceImageResolution", "nativeMaxImageResolution", "nativeWatermarkText",
            "nativeWatermarkColor", "nativeWatermarkFontSize", "nativeWatermarkRotation",
            "nativeWatermarkFont", "nativeTiledWatermarkText", "nativePdfa", "nativePdfua",
            "nativeTaggedPdf", "initialView", "initialPage", "magnification", "zoom",
            "pageLayout", "openBookmarkLevels", "resizeWindowToInitialPage", "centerWindow",
            "openInFullScreenMode", "displayPDFDocumentTitle", "hideViewerMenubar",
            "hideViewerToolbar", "hideViewerWindowControls"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/attach",
        fields: &[
            "files", "archives", "downloadFrom", "file", "name", "mimeType", "relationship"
        ],
        required: &["files", "file"],
    },
    RouteSpec {
        path: "/forms/pdf/attachments",
        fields: &[
            "files", "password", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/autotag",
        fields: &[
            "files", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/bookmarks",
        fields: &[
            "files", "password", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/compose",
        fields: &[
            "files", "archives", "downloadFrom", "paperSize", "paperWidth", "paperHeight",
            "placements", "dropSignatures"
        ],
        required: &["files", "placements"],
    },
    RouteSpec {
        path: "/forms/pdf/convert-colors",
        fields: &[
            "files", "archives", "downloadFrom", "target", "dropSignatures"
        ],
        required: &["files", "target"],
    },
    RouteSpec {
        path: "/forms/pdf/decrypt",
        fields: &[
            "files", "archives", "downloadFrom", "password", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/delete",
        fields: &[
            "files", "archives", "downloadFrom", "pages", "dropSignatures"
        ],
        required: &["files", "pages"],
    },
    RouteSpec {
        path: "/forms/pdf/detach",
        fields: &[
            "files", "archives", "downloadFrom", "name"
        ],
        required: &["files", "name"],
    },
    RouteSpec {
        path: "/forms/pdf/encrypt",
        fields: &[
            "files", "archives", "downloadFrom", "userPassword", "ownerPassword", "algorithm",
            "permissions", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/extract-attachments",
        fields: &[
            "files", "archives", "downloadFrom", "name"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/extract-text",
        fields: &[
            "files", "archives", "downloadFrom", "pages", "format", "invisible", "artifacts",
            "annotations"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/flatten-form",
        fields: &[
            "files", "archives", "downloadFrom", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/flatten-transparency",
        fields: &[
            "files", "archives", "downloadFrom", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/form",
        fields: &[
            "files", "password", "pages", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/info",
        fields: &[
            "files", "password", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/insert",
        fields: &[
            "files", "archives", "downloadFrom", "source", "at", "sourcePages", "dropSignatures"
        ],
        required: &["files", "source"],
    },
    RouteSpec {
        path: "/forms/pdf/merge",
        fields: &[
            "files", "archives", "downloadFrom", "fileBookmarks", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/metadata",
        fields: &[
            "files", "password", "archives", "downloadFrom"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/optimize",
        fields: &[
            "files", "archives", "downloadFrom", "objectStreams", "dedup", "recompressImages",
            "compressStreams", "subsetFonts", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/pipe",
        fields: &[
            "files", "stages", "archives", "downloadFrom"
        ],
        required: &["files", "stages"],
    },
    RouteSpec {
        path: "/forms/pdf/redact",
        fields: &[
            "files", "archives", "downloadFrom", "regions", "dropSignatures"
        ],
        required: &["files", "regions"],
    },
    RouteSpec {
        path: "/forms/pdf/remediate",
        fields: &[
            "files", "archives", "downloadFrom", "profile", "language", "aggressive",
            "figureAltText", "xml", "level", "documentType", "dropSignatures"
        ],
        required: &["files", "profile"],
    },
    RouteSpec {
        path: "/forms/pdf/render",
        fields: &[
            "files", "archives", "downloadFrom", "pages", "dpi", "format", "quality"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/rotate",
        fields: &[
            "files", "archives", "downloadFrom", "angle", "pages"
        ],
        required: &["files", "angle"],
    },
    RouteSpec {
        path: "/forms/pdf/select",
        fields: &[
            "files", "archives", "downloadFrom", "pages", "dropSignatures"
        ],
        required: &["files", "pages"],
    },
    RouteSpec {
        path: "/forms/pdf/set-bookmarks",
        fields: &[
            "files", "archives", "downloadFrom", "bookmarks"
        ],
        required: &["files", "bookmarks"],
    },
    RouteSpec {
        path: "/forms/pdf/set-form",
        fields: &[
            "files", "archives", "downloadFrom", "fields"
        ],
        required: &["files", "fields"],
    },
    RouteSpec {
        path: "/forms/pdf/set-metadata",
        fields: &[
            "files", "archives", "downloadFrom", "title", "author", "subject", "keywords",
            "creator", "producer", "creationDate", "modDate"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/sign",
        fields: &[
            "files", "archives", "downloadFrom", "certificate", "key", "certificatePassword",
            "reason", "location", "contactInfo", "name", "pades", "timestampUrl"
        ],
        required: &["files", "certificate"],
    },
    RouteSpec {
        path: "/forms/pdf/split",
        fields: &[
            "files", "archives", "downloadFrom", "every", "ranges", "dropSignatures"
        ],
        required: &["files"],
    },
    RouteSpec {
        path: "/forms/pdf/stamp-image",
        fields: &[
            "files", "archives", "downloadFrom", "image", "pages", "x", "y", "position", "width",
            "height", "opacity", "rotation"
        ],
        required: &["files", "image"],
    },
    RouteSpec {
        path: "/forms/pdf/stamp-pdf",
        fields: &[
            "files", "archives", "downloadFrom", "source", "sourcePage", "pages", "x", "y",
            "position", "scale", "opacity", "rotation"
        ],
        required: &["files", "source"],
    },
    RouteSpec {
        path: "/forms/pdf/stamp-text",
        fields: &[
            "files", "archives", "downloadFrom", "text", "pages", "x", "y", "position", "fontSize",
            "font", "color", "opacity", "rotation"
        ],
        required: &["files", "text"],
    },
    RouteSpec {
        path: "/forms/pdf/timestamp",
        fields: &[
            "files", "archives", "downloadFrom", "timestampUrl"
        ],
        required: &["files", "timestampUrl"],
    },
    RouteSpec {
        path: "/forms/pdf/validate",
        fields: &[
            "files", "password", "profile", "archives", "downloadFrom"
        ],
        required: &["files", "profile"],
    },
];

/// The route the given path names, if it is a form route.
pub fn find(path: &str) -> Option<&'static RouteSpec> {
    ROUTES.iter().find(|route| route.path == path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_route_requires_fields_it_accepts() {
        for route in ROUTES {
            for required in route.required {
                assert!(
                    route.accepts(required),
                    "{} requires '{required}' but does not accept it",
                    route.path
                );
            }
        }
    }

    #[test]
    fn every_documented_form_route_is_covered() {
        assert_eq!(ROUTES.len(), 43);
        assert!(find("/forms/pdf/pipe").is_some());
        assert!(find("/forms/pdf/merge").is_some_and(|r| r.accepts("fileBookmarks")));
    }
}
