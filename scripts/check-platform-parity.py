#!/usr/bin/env python3
from __future__ import annotations

import re
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
PLATFORM_SRC = ROOT / "crates" / "nookim-platform" / "src"
LIB_RS = PLATFORM_SRC / "lib.rs"

NON_PARITY_PUBLIC_FNS: dict[str, tuple[str, str]] = {
    "create_platform_hal": ("factory", "构造 PlatformHal 动态对象"),
    "start_platform_daemon": ("daemon-wrapper", "内部同时分发 windows_daemon 与 macos_daemon"),
    "acquire_single_instance": ("known-gap", "Windows 跨完整性互斥锁；macOS 依赖 .app 单实例行为"),
    "is_kanata_running": ("windows-only", "仅 Windows 用于检测外部 Kanata"),
    "run_keymap_worker_main": ("windows-only", "仅 Windows 键位层独立子进程入口"),
    "discover_platform_apps": ("windows-only", "仅 Windows shell:AppsFolder UWP/MSIX 发现"),
    "clipboard_owner_app_name": ("windows-only", "仅 Windows GetClipboardOwner 来源查询"),
    "localized_app_display_name": ("macos-only", "仅 macOS 读取 .app 本地化名称"),
    "resize_floating_window": ("known-gap", "macOS AppKit 顶边锚定缩放；Windows 暂未接入"),
}

REQUIRED_BACKENDS = {
    "macos.rs": "MacPlatformHal",
    "windows.rs": "WindowsPlatformHal",
    "fallback.rs": "FallbackPlatformHal",
}


def strip_comments_and_strings(text: str) -> str:
    out: list[str] = []
    i = 0
    n = len(text)
    in_line_comment = False
    block_depth = 0
    in_string = False

    while i < n:
        ch = text[i]
        nxt = text[i + 1] if i + 1 < n else ""

        if in_line_comment:
            if ch == "\n":
                in_line_comment = False
                out.append("\n")
            else:
                out.append(" ")
            i += 1
            continue

        if block_depth > 0:
            if ch == "/" and nxt == "*":
                block_depth += 1
                out.append("  ")
                i += 2
                continue
            if ch == "*" and nxt == "/":
                block_depth -= 1
                out.append("  ")
                i += 2
                continue
            out.append("\n" if ch == "\n" else " ")
            i += 1
            continue

        if in_string:
            if ch == "\\" and i + 1 < n:
                out.append("  ")
                i += 2
                continue
            if ch == '"':
                in_string = False
            out.append("\n" if ch == "\n" else " ")
            i += 1
            continue

        if ch == "/" and nxt == "/":
            in_line_comment = True
            out.append("  ")
            i += 2
            continue
        if ch == "/" and nxt == "*":
            block_depth = 1
            out.append("  ")
            i += 2
            continue
        if ch == '"':
            in_string = True
            out.append(" ")
            i += 1
            continue

        out.append(ch)
        i += 1

    return "".join(out)


def extract_block(clean: str, open_brace_idx: int) -> tuple[str, int]:
    depth = 0
    for i in range(open_brace_idx, len(clean)):
        if clean[i] == "{":
            depth += 1
        elif clean[i] == "}":
            depth -= 1
            if depth == 0:
                return clean[open_brace_idx + 1 : i], i + 1
    raise ValueError("Unbalanced braces")


def check_trait_no_default_bodies(clean: str, trait_name: str, errors: list[str]) -> list[str]:
    pattern = re.compile(rf"\btrait\s+{re.escape(trait_name)}\b[^{{]*\{{")
    match = pattern.search(clean)
    if not match:
        errors.append(f"Missing trait `{trait_name}` in {LIB_RS.relative_to(ROOT)}")
        return []

    body, _ = extract_block(clean, match.end() - 1)
    methods: list[str] = []
    pos = 0
    fn_pattern = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)\b")
    while True:
        fm = fn_pattern.search(body, pos)
        if not fm:
            break
        name = fm.group(1)
        methods.append(name)
        idx = fm.end()
        paren_depth = 0
        while idx < len(body):
            c = body[idx]
            if c == "(":
                paren_depth += 1
            elif c == ")":
                paren_depth -= 1
            elif paren_depth == 0 and c == ";":
                pos = idx + 1
                break
            elif paren_depth == 0 and c == "{":
                errors.append(
                    f"Trait `{trait_name}::{name}` must not define a default body (forces every OS to implement it explicitly)"
                )
                _, pos = extract_block(body, idx)
                break
            idx += 1
        else:
            errors.append(f"Failed to parse signature of `{trait_name}::{name}`")
            break
    return methods


def extract_top_level_pub_fns(clean: str) -> dict[str, str]:
    fns: dict[str, str] = {}
    depth = 0
    i = 0
    n = len(clean)
    pub_fn_re = re.compile(r"pub\s+fn\s+([A-Za-z_][A-Za-z0-9_]*)\b")

    while i < n:
        if depth == 0 and clean.startswith("pub", i) and (i == 0 or clean[i - 1] in "\n \t"):
            m = pub_fn_re.match(clean, i)
            if m:
                name = m.group(1)
                brace_idx = clean.find("{", m.end())
                if brace_idx == -1:
                    break
                body, end_idx = extract_block(clean, brace_idx)
                fns[name] = body
                i = end_idx
                continue
        if clean[i] == "{":
            depth += 1
        elif clean[i] == "}":
            depth = max(0, depth - 1)
        i += 1
    return fns


def main() -> int:
    errors: list[str] = []
    lib_text = LIB_RS.read_text(encoding="utf-8")
    lib_clean = strip_comments_and_strings(lib_text)

    hal_methods = check_trait_no_default_bodies(lib_clean, "PlatformHal", errors)
    parity_methods = check_trait_no_default_bodies(lib_clean, "PlatformParity", errors)

    for filename, struct_name in REQUIRED_BACKENDS.items():
        path = PLATFORM_SRC / filename
        if not path.exists():
            errors.append(f"Missing backend file {path.relative_to(ROOT)}")
            continue
        clean = strip_comments_and_strings(path.read_text(encoding="utf-8"))
        for trait_name in ("PlatformHal", "PlatformParity"):
            impl_re = re.compile(rf"\bimpl\s+(?:crate::)?{trait_name}\s+for\s+{struct_name}\b")
            if not impl_re.search(clean):
                errors.append(
                    f"Missing `impl {trait_name} for {struct_name}` in {path.relative_to(ROOT)}"
                )

    pub_fns = extract_top_level_pub_fns(lib_clean)
    for name, body in sorted(pub_fns.items()):
        if "ActivePlatform::" in body:
            if name in NON_PARITY_PUBLIC_FNS:
                errors.append(
                    f"`{name}` already delegates to ActivePlatform; remove it from NON_PARITY_PUBLIC_FNS"
                )
            continue

        if name not in NON_PARITY_PUBLIC_FNS:
            errors.append(
                f"Unclassified top-level `pub fn {name}` in crates/nookim-platform/src/lib.rs: "
                "route it through `PlatformParity` / `ActivePlatform::`, or register it with a reason in "
                "scripts/check-platform-parity.py (NON_PARITY_PUBLIC_FNS)."
            )
            continue

        kind, _ = NON_PARITY_PUBLIC_FNS[name]
        if kind == "daemon-wrapper":
            if "windows_daemon::" not in body or "macos_daemon::" not in body:
                errors.append(
                    f"`{name}` is marked daemon-wrapper but does not call both windows_daemon and macos_daemon"
                )

    for name in sorted(NON_PARITY_PUBLIC_FNS):
        if name not in pub_fns:
            errors.append(
                f"Stale entry `{name}` in NON_PARITY_PUBLIC_FNS (function no longer exists at top level of lib.rs)"
            )

    if errors:
        print("Platform parity check FAILED:", file=sys.stderr)
        for err in errors:
            print(f"  - {err}", file=sys.stderr)
        return 1

    print(
        f"Platform parity OK: PlatformHal({len(hal_methods)}) + PlatformParity({len(parity_methods)}) "
        f"+ classified exceptions({len(NON_PARITY_PUBLIC_FNS)})"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
