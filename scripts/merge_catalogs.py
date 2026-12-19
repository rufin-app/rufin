#!/usr/bin/env python3
"""Three-way merge of the gettext catalogs after a merge with upstream.

usage: merge_po.py <worktree> <base-rev> <ours-rev> <theirs-rev> [--overrides FILE] [--list-missing] LANG ...

Writes <worktree>/locales/<LANG>.po from the template <worktree>/locales/rufin.pot: one entry per
message the template lists, in its order. A message's translation comes from
  1. an override (msgstr, or a list for plurals), else
  2. the fork's catalog (ours), when it is translated there and differs from the base, else
  3. upstream's (theirs), else the base's, else left untranslated.
A catalog is searched under the message as the template spells it and under the other spelling
of the product name (Rufin / Musid); an entry found under the other spelling is rewritten to the
template's, with the product name replaced in its translation. Comments and the fuzzy flag of
the entry chosen are kept.
"""
import json
import pathlib
import re
import sys

BRAND_NEW, BRAND_OLD = "Musid", "Rufin"


SIMPLE = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\", "a": "\a", "b": "\b", "f": "\f", "v": "\v"}


def unquote(text):
    """The string a PO literal denotes: its escapes, octal ones as the UTF-8 bytes they are."""
    if "\\" not in text:
        return text
    out, index = bytearray(), 0
    while index < len(text):
        character = text[index]
        if character != "\\":
            out += character.encode("utf-8")
            index += 1
            continue
        follow = text[index + 1]
        if follow in SIMPLE:
            out += SIMPLE[follow].encode("utf-8")
            index += 2
        elif follow in "xX":
            out.append(int(text[index + 2 : index + 4], 16))
            index += 4
        elif follow in "01234567":
            out.append(int(text[index + 1 : index + 4], 8))
            index += 4
        else:
            raise ValueError(f"unknown escape \\{follow}")
    return out.decode("utf-8")


def piece(line):
    body = line.strip()
    return unquote(body[body.index('"') + 1 : body.rindex('"')])


def parse(text):
    """{key: entry} with key = (ctxt, msgid, plural); entry has lines, strs, comments, fuzzy."""
    header, entries, block = None, {}, []

    def flush():
        nonlocal header, block
        lines, block = block, []
        if not lines or any(line.startswith("#~") for line in lines):
            return
        if not any(line.startswith("msgid ") for line in lines):
            return
        comments = [line for line in lines if line.startswith("#")]
        ctxt = plural = None
        msgid, strs = [], []
        state = None
        for line in lines:
            if line.startswith("#"):
                state = None
            elif line.startswith("msgctxt "):
                ctxt, state = piece(line), None
            elif line.startswith("msgid_plural "):
                plural, state = piece(line), "plural"
            elif line.startswith("msgid "):
                msgid, state = piece(line), "msgid"
            elif re.match(r"msgstr(\[\d+])? ", line):
                strs.append(piece(line))
                state = "msgstr"
            elif line.startswith('"') and state:
                if state == "msgid":
                    msgid += piece(line)
                elif state == "plural":
                    plural += piece(line)
                else:
                    strs[-1] += piece(line)
        key = (ctxt, msgid, plural)
        if msgid == "" and ctxt is None:
            header = lines
            return
        entries[key] = {
            "lines": lines,
            "strs": strs,
            "comments": comments,
            "fuzzy": any("fuzzy" in line for line in comments),
        }

    for line in text.split("\n"):
        if line.strip() == "":
            flush()
        else:
            block.append(line)
    flush()
    return header, entries


def show(rev, path):
    import subprocess
    shown = subprocess.run(
        ["git", "-C", str(ROOT), "show", f"{rev}:{path}"], capture_output=True, text=True
    )
    # A language one side does not have yet reads as an empty catalog.
    return shown.stdout if shown.returncode == 0 else ""


def quoted(value):
    return json.dumps(value, ensure_ascii=False)


def entry_lines(comments, key, strs):
    ctxt, msgid, plural = key
    lines = list(comments)
    if ctxt is not None:
        lines.append(f"msgctxt {quoted(ctxt)}")
    lines.append(f"msgid {quoted(msgid)}")
    if plural is None:
        lines.append(f"msgstr {quoted(strs[0] if strs else '')}")
    else:
        lines.append(f"msgid_plural {quoted(plural)}")
        forms = strs or ["", ""]
        for index, value in enumerate(forms):
            lines.append(f"msgstr[{index}] {quoted(value)}")
    return lines


def alternate(key):
    ctxt, msgid, plural = key
    return (
        ctxt.replace(BRAND_NEW, BRAND_OLD) if ctxt else ctxt,
        msgid.replace(BRAND_NEW, BRAND_OLD),
        plural.replace(BRAND_NEW, BRAND_OLD) if plural else plural,
    )


def find(catalog, key):
    """(entry, found under the other spelling of the name) or (None, False)."""
    if key in catalog:
        return catalog[key], False
    other = alternate(key)
    return catalog.get(other), other in catalog


def translated(entry):
    return entry is not None and any(value.strip() for value in entry["strs"])


def merge(lang, overrides):
    path = f"locales/{lang}.po"
    base_header, base = parse(show(BASE, path))
    ours_header, ours = parse(show(OURS, path))
    theirs_header, theirs = parse(show(THEIRS, path))
    _, template = parse((ROOT / "locales/rufin.pot").read_text(encoding="utf-8"))
    counts = {"override": 0, "ours": 0, "theirs": 0, "base": 0, "none": 0}
    missing = []
    out = ["\n".join(ours_header or theirs_header or base_header or ['msgid ""', 'msgstr ""'])]
    for key in template:
        ctxt, msgid, plural = key
        source, entry, lines = None, None, None
        if msgid in overrides:
            value = overrides[msgid]
            strs = value if isinstance(value, list) else [value]
            lines, source = entry_lines([], key, strs), "override"
            entry = {"strs": strs, "fuzzy": False}
        else:
            o, o_other = find(ours, key)
            b, _ = find(base, key)
            t, t_other = find(theirs, key)
            if translated(o) and (not translated(b) or o["strs"] != b["strs"]):
                entry, source, other = o, "ours", o_other
            elif translated(t):
                entry, source, other = t, "theirs", t_other
            elif translated(b):
                entry, source, other = b, "base", False
            elif o or t or b:
                entry, source, other = o or t, "none", o_other if o else t_other
            if entry is not None:
                if other:
                    # Found under the other spelling: rewrite it to the template's message.
                    strs = [value.replace(BRAND_OLD, BRAND_NEW) for value in entry["strs"]]
                    lines = entry_lines(entry["comments"], key, strs)
                    entry = dict(entry, strs=strs)
                else:
                    lines = entry["lines"]
        if entry is None:
            lines = entry_lines([], key, [])
            source, entry = "none", {"strs": [], "fuzzy": False}
        counts[source] += 1
        if not translated(entry) or entry["fuzzy"]:
            missing.append((key, entry["strs"], entry["fuzzy"], source))
        out.append("\n".join(lines))
    (ROOT / path).write_text("\n\n".join(out) + "\n", encoding="utf-8")
    print(f"{lang}: " + ", ".join(f"{name} {count}" for name, count in counts.items())
          + f"; untranslated or fuzzy: {len(missing)}")
    return missing


args = sys.argv[1:]
ROOT = pathlib.Path(args[0])
BASE, OURS, THEIRS = args[1:4]
rest = args[4:]
overrides = {}
if "--overrides" in args:
    index = args.index("--overrides")
    overrides = json.loads(pathlib.Path(args[index + 1]).read_text(encoding="utf-8"))
    rest = [a for i, a in enumerate(args) if i not in (index, index + 1) and i >= 4]
langs = [a for a in rest if not a.startswith("--")]
for lang in langs:
    missing = merge(lang, overrides.get(lang, {}))
    if "--list-missing" in args:
        for key, strs, fuzzy, source in missing:
            print("   ", "fuzzy" if fuzzy else "empty", source,
                  quoted(key[1])[:220], "" if not strs else quoted(strs)[:200])
