#!/usr/bin/env python3
"""Scrub captured clickhousectl fixtures, or check that fixtures are clean (WB-005).

  scrub-fixture.py [--project DIR] FILE...   rewrite FILEs in place
  scrub-fixture.py --check DIR...            exit 1 listing every file that leaks

Scrubbing: the project dir -> /home/user/acme, $HOME -> /home/user, $USER -> user, this machine's
hostname -> host.example, pids -> 4242, ISO timestamps -> 2026-01-01T00:00:00Z, and identity
fields (email, user/key/org ids, names inside `identity`) -> fixed fakes. Ports are kept. Binary
paths end up under /home/user/.clickhouse/versions/... because $HOME is replaced first.

The check fails a file that contains the current $HOME, $USER as a path component (or as a word
when it is at least three characters long), this machine's hostname, an email outside
@example.com, or a string shaped like an API key or secret.
"""

import json
import os
import re
import socket
import sys
from pathlib import Path

FAKE_HOME = "/home/user"
FAKE_PROJECT = "/home/user/acme"
FAKE_USER = "user"
FAKE_HOST = "host.example"
FAKE_PID = 4242
FAKE_TIME = "2026-01-01T00:00:00Z"
FAKE_EMAIL = "user@example.com"
FAKE_UUID = "00000000-0000-4000-8000-0000000000aa"
FAKE_KEY_ID = "EXAMPLEKEYID00000000"
FAKE_CONTAINER = "0123456789ab"

TIMESTAMP = re.compile(r"\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?(?:Z|[+-]\d{2}:?\d{2})?")
EMAIL = re.compile(r"[A-Za-z0-9._%+-]+@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)*\.[A-Za-z]{2,})")
SECRET_SHAPES = [
    re.compile(r"4b1d[A-Za-z0-9]{28,}"),  # ClickHouse Cloud API secret prefix
    re.compile(r"sk-[A-Za-z0-9_-]{20,}"),
    re.compile(r"AKIA[0-9A-Z]{16}"),
    re.compile(r"gh[pousr]_[A-Za-z0-9]{30,}"),
    re.compile(r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    re.compile(
        r'"(?:api_?secret|apiSecret|secret|password|token|access_token|refresh_token)"\s*:\s*"(?!<redacted>|•)[^"]{6,}"',
        re.IGNORECASE,
    ),
]

# JSON keys whose values are replaced wherever they appear.
KEY_FAKES = {
    "pid": FAKE_PID,
    "email": FAKE_EMAIL,
    "userId": FAKE_UUID,
    "keyId": FAKE_KEY_ID,
    "key_id": FAKE_KEY_ID,
    "api_key_id": FAKE_KEY_ID,
    "organizationId": FAKE_UUID,
    "organizationName": "Example Org",
    "container_id": FAKE_CONTAINER,
}


def hostnames():
    names = {socket.gethostname()}
    try:
        names.add(socket.getfqdn())
    except OSError:
        pass
    names |= {n.split(".")[0] for n in list(names)}
    return sorted((n for n in names if n and n != "localhost" and len(n) >= 3), key=len, reverse=True)


def path_forms(p):
    """A path and its resolved form (macOS /var -> /private/var)."""
    forms = {str(p).rstrip("/")}
    try:
        forms.add(str(Path(p).resolve()).rstrip("/"))
    except OSError:
        pass
    return sorted((f for f in forms if f), key=len, reverse=True)


def scrub_text(text, project):
    if project:
        for form in path_forms(project):
            text = text.replace(form, FAKE_PROJECT)
    home = os.environ.get("HOME", "")
    if home and home != "/":
        for form in path_forms(home):
            text = text.replace(form, FAKE_HOME)
    user = os.environ.get("USER", "")
    if user:
        text = re.sub(r"(?<=/)" + re.escape(user) + r"(?=/|\"|$)", FAKE_USER, text)
    for host in hostnames():
        text = re.sub(r"\b" + re.escape(host) + r"\b", FAKE_HOST, text)
    text = TIMESTAMP.sub(FAKE_TIME, text)
    return EMAIL.sub(lambda m: m.group(0) if m.group(1) == "example.com" else FAKE_EMAIL, text)


def scrub_json(value, in_identity=False):
    if isinstance(value, dict):
        out = {}
        for k, v in value.items():
            if k in KEY_FAKES and v is not None:
                out[k] = KEY_FAKES[k]
            elif in_identity and k == "name" and isinstance(v, str):
                out[k] = "Example User"
            else:
                out[k] = scrub_json(v, in_identity or k == "identity")
        return out
    if isinstance(value, list):
        return [scrub_json(v, in_identity) for v in value]
    return value


def scrub_file(path, project):
    text = scrub_text(path.read_text(), project)
    if path.suffix == ".json":
        text = json.dumps(scrub_json(json.loads(text)), indent=2, ensure_ascii=False) + "\n"
    path.write_text(text)


def leaks(text):
    found = []
    home = os.environ.get("HOME", "")
    if home and home != "/" and home in text:
        found.append("$HOME")
    user = os.environ.get("USER", "")
    if user:
        if re.search(r"/" + re.escape(user) + r"(?=/|\"|\s|$)", text):
            found.append("$USER path component")
        elif len(user) >= 3 and re.search(r"(?<![A-Za-z0-9_.-])" + re.escape(user) + r"(?![A-Za-z0-9_-])", text):
            found.append("$USER")
    for host in hostnames():
        if re.search(r"\b" + re.escape(host) + r"\b", text):
            found.append("hostname " + host)
    for m in EMAIL.finditer(text):
        if m.group(1) != "example.com":
            found.append("email " + m.group(0))
    for pat in SECRET_SHAPES:
        if pat.search(text):
            found.append("secret shape " + pat.pattern[:24])
    return found


def check(dirs):
    bad = 0
    for d in dirs:
        for path in sorted(Path(d).rglob("*")):
            if not path.is_file():
                continue
            # Latin-1 maps every byte, so binary VT captures are checked too.
            found = leaks(path.read_bytes().decode("latin-1"))
            if found:
                bad += 1
                print(f"{path}: {', '.join(found)}", file=sys.stderr)
    return 1 if bad else 0


def main(argv):
    if argv[:1] == ["--check"]:
        if len(argv) < 2:
            print("usage: scrub-fixture.py --check DIR...", file=sys.stderr)
            return 2
        return check(argv[1:])
    project = None
    if argv[:1] == ["--project"]:
        if len(argv) < 2:
            print("usage: scrub-fixture.py [--project DIR] FILE...", file=sys.stderr)
            return 2
        project, argv = argv[1], argv[2:]
    if not argv:
        print("usage: scrub-fixture.py [--project DIR] FILE... | --check DIR...", file=sys.stderr)
        return 2
    for f in argv:
        scrub_file(Path(f), project)
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
