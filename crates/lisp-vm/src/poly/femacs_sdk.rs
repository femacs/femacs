#![forbid(unsafe_code)]
//! Cross-language `femacs` SDK descriptor shared between Rust, Elisp, Eliscript, and JS/TS.

/// Canonical SDK method descriptor used to drive both runtime dispatch and `.d.ts` output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SdkMethodSpec {
    pub namespace: &'static str,
    pub name: &'static str,
    pub params_ts: &'static str,
    pub return_ts: &'static str,
    pub doc: &'static str,
}

/// Complete frozen SDK API surface for FEmacs extensions.
pub const SDK_METHODS: &[SdkMethodSpec] = &[
    SdkMethodSpec {
        namespace: "femacs",
        name: "version",
        params_ts: "",
        return_ts: "string",
        doc: "Return the FEmacs runtime version string.",
    },
    SdkMethodSpec {
        namespace: "femacs",
        name: "evalElisp",
        params_ts: "source: string",
        return_ts: "unknown",
        doc: "Evaluate an Elisp expression on the active isolate.",
    },
    SdkMethodSpec {
        namespace: "femacs",
        name: "evalEliscript",
        params_ts: "source: string",
        return_ts: "unknown",
        doc: "Evaluate an Eliscript native IR bundle or source string.",
    },
    SdkMethodSpec {
        namespace: "femacs",
        name: "evalJs",
        params_ts: "source: string",
        return_ts: "unknown",
        doc: "Evaluate JavaScript or type-stripped TypeScript source code.",
    },
    SdkMethodSpec {
        namespace: "femacs",
        name: "callElisp",
        params_ts: "name: string, ...args: unknown[]",
        return_ts: "unknown",
        doc: "Invoke a live Elisp function by symbol name on the shared heap.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "current",
        params_ts: "",
        return_ts: "BufferHandle",
        doc: "Return a handle to the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "create",
        params_ts: "name: string",
        return_ts: "BufferHandle",
        doc: "Get or create a buffer by name.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "switchTo",
        params_ts: "name: string",
        return_ts: "BufferHandle",
        doc: "Make the named buffer current.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "insert",
        params_ts: "text: string",
        return_ts: "void",
        doc: "Insert text at point in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "text",
        params_ts: "buffer?: BufferHandle",
        return_ts: "string",
        doc: "Read the contents of the given or active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "substring",
        params_ts: "start: number, end: number",
        return_ts: "string",
        doc: "Return a substring from the active buffer between 1-based positions.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "deleteRegion",
        params_ts: "start: number, end: number",
        return_ts: "void",
        doc: "Delete text between 1-based positions in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "point",
        params_ts: "",
        return_ts: "number",
        doc: "Return the current point position in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "pointMin",
        params_ts: "",
        return_ts: "number",
        doc: "Return the minimum accessible position in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "pointMax",
        params_ts: "",
        return_ts: "number",
        doc: "Return the maximum accessible position in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "gotoChar",
        params_ts: "pos: number",
        return_ts: "number",
        doc: "Move point to `pos` in the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.buffer",
        name: "name",
        params_ts: "",
        return_ts: "string",
        doc: "Return the name of the active buffer.",
    },
    SdkMethodSpec {
        namespace: "femacs.command",
        name: "register",
        params_ts: "name: string, handler: (...args: unknown[]) => unknown",
        return_ts: "void",
        doc: "Register an interactive command visible across all languages.",
    },
    SdkMethodSpec {
        namespace: "femacs.command",
        name: "invoke",
        params_ts: "name: string, ...args: unknown[]",
        return_ts: "unknown",
        doc: "Invoke a registered command by name.",
    },
    SdkMethodSpec {
        namespace: "femacs.hooks",
        name: "add",
        params_ts: "hookName: string, handler: (...args: unknown[]) => unknown",
        return_ts: "void",
        doc: "Attach a listener to an editor hook.",
    },
    SdkMethodSpec {
        namespace: "femacs.hooks",
        name: "remove",
        params_ts: "hookName: string, handler: (...args: unknown[]) => unknown",
        return_ts: "void",
        doc: "Detach a listener from an editor hook.",
    },
    SdkMethodSpec {
        namespace: "femacs.hooks",
        name: "run",
        params_ts: "hookName: string, ...args: unknown[]",
        return_ts: "void",
        doc: "Execute all listeners attached to an editor hook.",
    },
    SdkMethodSpec {
        namespace: "femacs.markers",
        name: "create",
        params_ts: "pos?: number",
        return_ts: "MarkerHandle",
        doc: "Create a buffer marker at `pos` or point.",
    },
    SdkMethodSpec {
        namespace: "femacs.overlays",
        name: "create",
        params_ts: "start: number, end: number",
        return_ts: "OverlayHandle",
        doc: "Create an overlay spanning `[start, end)`.",
    },
    SdkMethodSpec {
        namespace: "femacs.events",
        name: "on",
        params_ts: "event: string, listener: (payload: unknown) => void",
        return_ts: "Disposable",
        doc: "Subscribe to a host or extension event.",
    },
    SdkMethodSpec {
        namespace: "femacs.events",
        name: "emit",
        params_ts: "event: string, payload?: unknown",
        return_ts: "void",
        doc: "Emit an event to all registered listeners.",
    },
];

/// Return the SDK runtime version string (pinned to `CARGO_PKG_VERSION`).
#[inline]
pub const fn sdk_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// Return the list of distinct namespaces exposed by the SDK.
pub fn sdk_namespaces() -> Vec<&'static str> {
    let mut ns: Vec<&'static str> = Vec::new();
    for m in SDK_METHODS {
        if !ns.contains(&m.namespace) {
            ns.push(m.namespace);
        }
    }
    ns
}
