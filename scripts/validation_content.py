# SPDX-License-Identifier: MPL-2.0
"""Conservative, data-only exceptions; uncertainty keeps the owning proof."""
import json
import re
import unicodedata
from collections import Counter

CATALOGS = {
    "admin/locales/en.json", "admin/locales/fa.json",
    "identity/admin/locales/en.json", "identity/admin/locales/fa.json",
    "media/admin/locales/en.json", "media/admin/locales/fa.json",
}
# Recognize literal/comment spans, not Go grammar. Unmatched literal or block
# comment delimiters make the exception unavailable. Preserve all directives.
GO_SPAN = re.compile(rb'[^\S\r\n]*//[^\r\n]*|/\*.*?\*/|\x60[^\x60]*\x60|"(?:[^"\\\n]|\\[^\n])*"|\x27(?:[^\x27\\\n]|\\[^\n])*\x27|["\x27\x60]|/\*', re.S)
SPECIAL_COMMENT = re.compile(rb'(?i)(?:^\s*(?:output:|unordered output:|line\b|go:|\+build|export\b|extern\b|nolint\b|lint:|cgo\b|code generated\b|deprecated:)|SPDX|copyright|go:generate)')
PARAMETER = re.compile(r'\{[A-Za-z][A-Za-z0-9_]{0,63}\}')


def go_without_prose(data):
    # cgo preambles, documentation example output and generator directives are
    # executable inputs. Do not attempt to interpret their comment contracts.
    if re.search(rb'"C"|//go:generate|//line |/\*line |(?im:^\s*//\s*(?:unordered )?output\s*:)', data):
        return None
    try:
        data.decode("utf-8")
    except UnicodeError:
        return None
    if b'\x00' in data or b'\r' in data:
        return None
    parts, offset = [], 0
    for match in GO_SPAN.finditer(data):
        token = match.group()
        if token in (b'"', b"'", b'`', b'/*'):
            return None
        content = token.lstrip(b" \t")
        if (content.startswith(b"// ") and
                data[data.rfind(b"\n", 0, match.start()) + 1:match.start()].strip() == b"" and
                not SPECIAL_COMMENT.search(content[3:]) and
                content[3:4].isalpha() and
                match.end() < len(data) and data[match.end():match.end()+1] == b"\n"):
            parts.append(data[offset:match.start()])
            offset = match.end() + 1
    parts.append(data[offset:])
    return b"".join(parts)


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError("duplicate catalog field")
        result[key] = value
    return result


def json_bytes(value):
    # ASCII escaping plus Go's HTML escaping conservatively bounds the encoded
    # catalog (including Persian and other Unicode) without installing Go.
    return len(json.dumps(value, ensure_ascii=True, separators=(",", ":"))
               .replace("<", r"\u003c").replace(">", r"\u003e").replace("&", r"\u0026"))


def text_shape(value):
    if not isinstance(value, str) or not value.strip() or any(
        unicodedata.category(ch) in {"Cc", "Cs"} or (unicodedata.category(ch) == "Cf" and ch not in "\u200c\u200d") or ch in "<>&" for ch in value
    ):
        return None
    # Escaped/nested braces, new parameters or invalid syntax require the
    # native catalog proof. Simple substitutions must keep their multiplicity.
    literal = PARAMETER.sub("", value)
    if "{" in literal or "}" in literal:
        return None
    return Counter(PARAMETER.findall(value))


def catalog_copy(before, after):
    try:
        old, new = (json.loads(data.decode("utf-8"), object_pairs_hook=unique_object)
                    for data in (before, after))
        if not all(isinstance(doc, dict) for doc in (old, new)):
            return False
        if old.keys() != new.keys() or any(json.dumps(old[k], sort_keys=True) != json.dumps(new[k], sort_keys=True) for k in old if k != "messages"):
            return False
        old_messages, new_messages = old["messages"], new["messages"]
        if not all(isinstance(m, dict) for m in (old_messages, new_messages)):
            return False
        if old_messages.keys() != new_messages.keys():
            return False
        if len(after) > 256 * 1024:
            return False
        # Known built-in composition: at most Admin + one surface domain.
        # Bound each locale table below a quarter of the existing 64 KiB browser
        # budget, leaving space for two source locales per domain and the JSON wrapper. This is only
        # a fast-path test-selection proof, never a new product size limit.
        exported = {k: {"locale": new["locale"], "forms": forms}
                    for k, forms in new_messages.items()}
        if json_bytes(exported) >= 15 * 1024:
            return False
        for key, old_forms in old_messages.items():
            new_forms = new_messages[key]
            if not all(isinstance(f, dict) for f in (old_forms, new_forms)):
                return False
            if old_forms.keys() != new_forms.keys():
                return False
            for category, previous in old_forms.items():
                current = new_forms[category]
                if previous == current:
                    continue
                shape = text_shape(previous)
                if shape is None or shape != text_shape(current):
                    return False
                # Bound simple labels by the existing surface title limit;
                # do not change expansion cost for parameterized messages.
                if len(current.encode("utf-8")) > 512:
                    return False
                if shape and (json_bytes(current) > json_bytes(previous) or
                              len(current.encode("utf-8")) > len(previous.encode("utf-8"))):
                    return False
        return True
    except (UnicodeError, ValueError, TypeError, KeyError, RecursionError):
        return False


def content_only(path, before, after):
    if before == after:
        return True
    if path.endswith(".go"):
        old, new = go_without_prose(before), go_without_prose(after)
        return old is not None and new is not None and old == new
    if path in CATALOGS:
        return catalog_copy(before, after)
    return False
