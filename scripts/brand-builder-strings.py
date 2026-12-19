#!/usr/bin/env python3
"""Rename the product in translatable builder strings and keep the catalogs in step.

1. Every translatable property text in crates/ui/resources/**/*.ui that says the source product
   name (Rufin) says the fork's display name (Musid) instead.
2. In every locales/*.po, the entries whose msgid was such a string get the new msgid and their
   translation's name replaced as well. Entries are rewritten in place, line by line, so the
   rest of each catalog stays byte for byte as it was.
"""
import pathlib
import re
import sys

ROOT = pathlib.Path(__file__).resolve().parents[1]
OLD, NEW = 'Rufin', 'Musid'
PROPERTY = re.compile(r'(<property\b[^>]*\btranslatable="yes"[^>]*>)(.*?)(</property>)', re.S)


def unquote(lines):
    return ''.join(
        re.match(r'^(?:msgid\s+)?"(.*)"\s*$', line).group(1) for line in lines
    )


def ui_rename():
    renamed = {}
    for path in sorted((ROOT / 'crates/ui/resources').rglob('*.ui')):
        text = path.read_text(encoding='utf-8')
        changed = False

        def sub(match):
            nonlocal changed
            body = match.group(2)
            if OLD not in body:
                return match.group(0)
            changed = True
            return match.group(1) + body.replace(OLD, NEW) + match.group(3)

        new_text = PROPERTY.sub(sub, text)
        if changed:
            path.write_text(new_text, encoding='utf-8')
            # Collect msgids before/after for the catalogs.
            for match in PROPERTY.finditer(text):
                body = match.group(2)
                if OLD in body:
                    renamed[body.strip()] = body.replace(OLD, NEW).strip()
    return renamed


def po_rename(renamed):
    for path in sorted((ROOT / 'locales').glob('*.po')):
        lines = path.read_text(encoding='utf-8').split('\n')
        out, entry = [], []

        def flush(entry):
            if not entry:
                return
            # Locate the msgid block (msgid "..." plus continuation lines).
            try:
                start = next(i for i, line in enumerate(entry) if line.startswith('msgid "'))
            except StopIteration:
                out.extend(entry)
                return
            end = start + 1
            while end < len(entry) and entry[end].startswith('"'):
                end += 1
            try:
                msgid = unquote(entry[start:end])
            except AttributeError:
                print('could not read an entry in', path, entry[start:end], file=sys.stderr)
                raise
            target = renamed.get(msgid)
            if target is None:
                # A second pass over an already renamed catalog must change nothing.
                if msgid in renamed.values():
                    for i in range(start, len(entry)):
                        entry[i] = entry[i].replace(OLD, NEW)
                out.extend(entry)
                return
            for i in range(start, end):
                entry[i] = entry[i].replace(OLD, NEW)
            try:
                str_start = next(i for i, line in enumerate(entry) if line.startswith('msgstr "'))
            except StopIteration:
                out.extend(entry)
                return
            str_end = str_start + 1
            while str_end < len(entry) and entry[str_end].startswith('"'):
                str_end += 1
            for i in range(str_start, str_end):
                entry[i] = entry[i].replace(OLD, NEW)
            out.extend(entry)

        for line in lines:
            if line.strip() == '':
                flush(entry)
                entry = []
                out.append(line)
            else:
                entry.append(line)
        flush(entry)
        new_text = '\n'.join(out)
        if new_text != '\n'.join(lines):
            path.write_text(new_text, encoding='utf-8')


# --ui-only renames the builder strings and leaves the catalogs alone: after a merge with
# upstream they are rebuilt by scripts/merge_catalogs.py, which reads every message under
# both spellings of the name.
if __name__ == '__main__':
    mapping = ui_rename()
    print('builder strings renamed:', len(mapping))
    if '--ui-only' in sys.argv:
        sys.exit(0)
    po_rename(mapping)
    for path in sorted((ROOT / 'locales').glob('*.po')):
        text = path.read_text(encoding='utf-8')
        print(path.name, 'msgids still naming the source product:',
              len(re.findall(r'^msgid ".*' + OLD, text, re.M)))
