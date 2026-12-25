# SPDX-License-Identifier: MIT
"""Project PreToolUse adapter. Denials only: never bypass a host's permission checks."""

import json
import os
import re
import sys


# An ordinary inspection should remain possible even on a full volume.
INSPECT = re.compile(
    r"(?ix)^(?:"
    r"(?:pwd|ls|dir|cat|head|tail|wc|type|rg|grep|where|which|whoami|df|du|"
    r"get-(?:childitem|content|filehash|item|location|process|command|psdrive|date)|"
    r"select-(?:string|object)|measure-object|sort-object|format-(?:list|table)|"
    r"test-path|resolve-path|write-output|set-location|cd|push-location|pop-location|"
    r"git\s+(?:--no-optional-locks\s+)?(?:status|log|diff|rev-parse|grep|show|"
    r"ls-files|ls-tree|branch\s+--show-current|worktree\s+list|diff-files|blame|describe)"
    r")(?=\s|$)|"
    r"(?:cargo|rustc|node|python3?|claude|agy|codex)(?:\.exe)?\s+(?:--version|-V|--help)$"
    r")"
)

ENTRY = re.compile(
    r"""(?ix)^\s*(?:&\s*)?(?:python3?|py)(?:\.exe)?\s+(?:(?:-[IB]+|-3(?:\.\d+)?)\s+)*
    (?:"[^"\n]*\btools[\\/]exr_guard\.py"|'[^'\n]*\btools[\\/]exr_guard\.py'|
    [^\s;&|]*\btools[\\/]exr_guard\.py)\s+
    (?:status\s*$|reap\s*$|run\s+--agent(?:\s+|=)[\w.-]+\s+--\s+\S)"""
)
REDIRECT = re.compile(r"(?i)(?:CARGO_(?:BUILD_)?(?:TARGET|BUILD)_DIR\s*="
                      r"|--target-dir(?:=|\s)|build\.(?:target-dir|build-dir)\s*=)")
HOW = ("EXReader: run the build, QA command or background agent under "
       "python -I -B tools/exr_guard.py run --agent NAME -- COMMAND [ARGS]. "
       "Use one foreground command or a script, without chaining shell commands.")


def decision(command, store):
    # No shell or eval. Reject compound bypasses outside a supervised tree.
    if not isinstance(command, str) or not command.strip():
        return "EXReader: missing shell command. " + HOW
    text = command.strip()
    if os.environ.get("EXR_RUN_DIR"):
        if not store.validated_run():
            return HOW
        if REDIRECT.search(text):
            return "Use the inherited EXReader cache location. " + HOW
        return None
    if ENTRY.match(text):
        rest = text[1:] if text.startswith("&") else text
        if not re.search(r"[\r\n;&|<>\x60]|\$\(", rest):
            return None
        return HOW
    if re.search(r"[\r\n;&<>\x60]|\$\(|(?:--pre|--exec-path|--ext-diff)\b", text):
        return HOW
    if all(INSPECT.match(part.strip()) for part in text.split("|")):
        return None
    return HOW


def pre_tool(host, factory):
    # AGY requires exit 0 + decision=deny even on policy errors. The other
    # clients consume hookSpecificOutput. Never log stdin (it can include prompts).
    try:
        data = json.load(sys.stdin)
        if host == "agy":
            cmd = data["toolCall"]["args"]["CommandLine"]
        else:
            cmd = data["tool_input"]["command"]
        reason = decision(cmd, factory())
    except Exception:
        reason = "EXReader could not verify the background job. " + HOW
    if reason:
        if host == "agy":
            answer = {"decision": "deny", "reason": reason}
        else:
            answer = {"hookSpecificOutput": {"hookEventName": "PreToolUse",
                                            "permissionDecision": "deny",
                                            "permissionDecisionReason": reason}}
        print(json.dumps(answer))
    elif host == "agy":
        print("{}")
    return 0
