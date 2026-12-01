import warnings, pytest
from exhash import MAXLEN, line_hash, lnhash, lnhashview, lnhashview_file, exhash, file_exhash, lnhashview_cell, cell_exhash, truncate_diff
def test_lnhashview_display(tmp_path):
    q = chr(39)
    txt = f'x = "a" + {q}b{q}' + chr(10) + 'y = 1' + chr(10)
    v = lnhashview(txt)
    assert str(v) == chr(10).join(v)
    assert f'"a" + {q}b{q}' in str(v)
    f = tmp_path/'t.py'
    f.write_text(txt)
    assert str(lnhashview_file(str(f))) == str(v)



def test_line_hash_returns_2_base64url():
    h = line_hash("hello")
    assert len(h) == 2
    assert all(c in 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_' for c in h)

def test_line_hash_deterministic():
    assert line_hash("foo") == line_hash("foo")
    assert line_hash("foo") != line_hash("bar")

def test_line_hash_matches_stdlib_crc32():
    import base64, zlib
    from fastcore.tools import line_hash as py_hash
    for s in ["", "hello", "    indented", "café ünïcode", "a|b|c", "x"*300]:
        h = (zlib.crc32(s.encode()) & 0xfff) << 4
        assert line_hash(s) == py_hash(s) == base64.urlsafe_b64encode(h.to_bytes(2, 'big')).decode()[:2]

def test_lnhash_format():
    addr = lnhash(1, "hello")
    assert addr.startswith("1|")
    assert addr.endswith("|")
    assert line_hash("hello") in addr

def test_lnhashview():
    lines = lnhashview("a\nb\nc")
    assert len(lines) == 3
    assert lines[0].endswith("|a")
    assert lines[2].endswith("|c")
    assert lines[0].startswith(lnhash(1, "a"))

def test_lnhashview_empty(): assert lnhashview("") == []


def test_lnhashview_pads_line_numbers_for_shown_range():
    text = "\n".join(f"line {i}" for i in range(1, 12))
    lines = lnhashview(text, start=9, end=11)
    assert lines[0].startswith(f" {lnhash(9, 'line 9')}")
    assert lines[1].startswith(lnhash(10, 'line 10'))

def test_exhash_noop():
    res = exhash("foo\nbar\n", [])
    assert res["lines"] == ["foo", "bar"]
    assert '\n'.join(res["lines"]) == "foo\nbar"
    assert res["modified"] == []
    assert res["deleted"] == []

def test_exhash_substitute():
    text = "foo\nbar\n"
    addr = lnhash(1, "foo")
    res = exhash(text, [(addr, "s", "foo", "baz")])
    assert res["lines"] == ["baz", "bar"]
    assert res["modified"] == [1]
    assert len(res["hashes"]) == 2


def test_exhash_substitute_tuple_replacement_newline():
    text = "foo\n"
    addr = lnhash(1, "foo")
    res = exhash(text, [(addr, "s", "foo", "bar\nbaz")])
    assert res["lines"] == ["bar", "baz"]


def test_exhash_substitute_tuple_chooses_delimiter_for_slashes():
    text = "a/b\n"
    addr = lnhash(1, "a/b")
    res = exhash(text, [(addr, "s", "a/b", "c/d")])
    assert res["lines"] == ["c/d"]

def test_exhash_substitute_rust_capture_groups():
    text = "abc123def\n"
    addr = lnhash(1, "abc123def")
    res = exhash(text, [(addr, "s", "([a-z]+)([0-9]+)([a-z]+)", "$1-<$2>-$3")])
    assert res["lines"] == ["abc-<123>-def"]

def test_exhash_substitute_rust_whole_match():
    text = "abc123def\n"
    addr = lnhash(1, "abc123def")
    res = exhash(text, [(addr, "s", "[0-9]+", "[$0]")])
    assert res["lines"] == ["abc[123]def"]

def test_exhash_substitute_rust_named_capture_groups():
    text = "abc123def\n"
    addr = lnhash(1, "abc123def")
    res = exhash(text, [(addr, "s", "(?P<head>[a-z]+)(?P<num>[0-9]+)(?P<tail>[a-z]+)", "${head}<${num}>${tail}")])
    assert res["lines"] == ["abc<123>def"]

def test_exhash_substitute_preserves_pattern_escapes():
    text = "abc123def\n"
    addr = lnhash(1, "abc123def")
    res = exhash(text, [(addr, "s", r"\d+", "X")])
    assert res["lines"] == ["abcXdef"]

def test_exhash_transliterate_range():
    text = "abc\ncab\n"
    a1, a2 = lnhash(1, "abc"), lnhash(2, "cab")
    res = exhash(text, [(f"{a1},{a2}", "y", "abc", "ABC")])
    assert res["lines"] == ["ABC", "CAB"]
    assert res["modified"] == [1, 2]

def test_exhash_delete():
    text = "a\nb\nc\n"
    addr = lnhash(2, "b")
    res = exhash(text, [(addr, "d")])
    assert res["lines"] == ["a", "c"]
    assert 2 in res["deleted"]

def test_exhash_percent_whole_file_join():
    text = "a\nb\nc\n"
    res = exhash(text, [("%", "j")])
    assert res["lines"] == ["a b c"]
    assert res["deleted"] == [2, 3]

def test_exhash_percent_on_empty_file_is_noop():
    res = exhash("", [("%", "s", "foo", "bar")])
    assert res["lines"] == []
    assert res["modified"] == []
    assert res["deleted"] == []

def test_exhash_dollar_addr1_and_addr2_forms():
    text = "a\nb\nc\n"
    res = exhash(text, [("$", "d")])
    assert res["lines"] == ["a", "b"]
    a2 = lnhash(2, "b")
    res = exhash(text, [(f"{a2},$", "d")])
    assert res["lines"] == ["a"]

def test_exhash_move_destination_can_use_last_line():
    text = "a\nb\nc\n"
    a1 = lnhash(1, "a")
    res = exhash(text, [(a1, "m", "$")])
    assert res["lines"] == ["b", "c", "a"]
    assert res["modified"] == [3]

def test_exhash_custom_sw():
    text = "a\n"
    a1 = lnhash(1, "a")
    res = exhash(text, [(a1, ">", "1")], sw=2)
    assert res["lines"] == ["  a"]
    assert res["modified"] == [1]

def test_exhash_append():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    res = exhash(text, [(addr, "a", "x\ny")])
    assert res["lines"] == ["a", "x", "y", "b"]
    assert res["modified"] == [2, 3]

def test_exhash_warns_on_ex_style_dot_terminator_for_text_block():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    with pytest.warns(UserWarning, match=r"final '\.' line will be inserted literally"): res = exhash(text, [(addr, "a", "x\n.")])
    assert res["lines"] == ["a", "x", ".", "b"]

def test_exhash_does_not_warn_for_nontrailing_dot_line():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    with warnings.catch_warnings(record=True) as caught:
        warnings.simplefilter("always")
        res = exhash(text, [(addr, "a", ".\nx")])
    assert res["lines"] == ["a", ".", "x", "b"]
    assert not caught

def test_exhash_text_payload_newline_starts_with_blank_line():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    res = exhash(text, [(addr, "a", "\nx")])
    assert res["lines"] == ["a", "", "x", "b"]


def test_exhash_tuple_payload_command():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    res = exhash(text, [(addr, "a", "x\ny")])
    assert res["lines"] == ["a", "x", "y", "b"]

def test_exhash_insert():
    text = "a\nb\n"
    addr = lnhash(2, "b")
    res = exhash(text, [(addr, "i", "x")])
    assert res["lines"] == ["a", "x", "b"]
    assert res["modified"] == [2]

def test_exhash_inline_change_preserves_leading_spaces():
    text = "if endline > len(lines):\n"
    addr = lnhash(1, "if endline > len(lines):")
    res = exhash(text, [(addr, "c", "    if endline > len(lines): endline = len(lines)")])
    assert res["lines"] == ["    if endline > len(lines): endline = len(lines)"]

def test_exhash_text_block_can_start_on_command_line():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    res = exhash(text, [(addr, "c", "first\nsecond")])
    assert res["lines"] == ["first", "second", "b"]
    res = exhash(text, [(addr, "a", "    indented\nnext")])
    assert res["lines"] == ["a", "    indented", "next", "b"]

def test_exhash_indent_int_level():
    "Doc says `(addr, '>', n)` with numeric n: ints must be accepted (and mean levels, not text)"
    text = "a\nb\n"
    addr = lnhash(1, "a")
    res = exhash(text, [(addr, ">", 2)])
    assert res["lines"] == ["        a", "b"]
    res = exhash("        a\nb\n", [(lnhash(1, "        a"), "<", 1)])
    assert res["lines"] == ["    a", "b"]

def test_exhash_stale_hash_raises():
    text = "hello\nworld\n"
    addr = lnhash(1, "wrong")
    with pytest.raises(ValueError): exhash(text, [(addr, "d")])

def test_exhash_result_supports_dict_access():
    text = "foo\nbar\n"
    addr = lnhash(1, "foo")
    res = exhash(text, [(addr, "s", "foo", "baz")])
    assert res["lines"] == ["baz", "bar"]
    assert res["modified"] == [1]
    assert res.lines == ["baz", "bar"]

def test_exhash_format_diff():
    text = "foo\nbar\n"
    addr = lnhash(1, "foo")
    res = exhash(text, [(addr, "s", "foo", "baz")])
    diff = res.format_diff()
    assert diff.startswith("--- original\n+++ modified\n")
    assert repr(diff) == str(diff)
    assert f"-{lnhash(1, 'foo')}foo" in diff
    assert f"+{lnhash(1, 'baz')}baz" in diff

def test_exhash_format_diff_no_changes():
    res = exhash("foo\n", [])
    assert res.format_diff() == ""


def test_diff_groups_contiguous_changes():
    text = "a\nb\nkeep\nc\nd\n"
    res = exhash(text, [("%", "g", "^[a-d]$", (">",))])
    rows = res.format_diff().splitlines()[2:]
    assert [r[0] for r in rows] == list("--++ --++")
    assert [r.split("|", 2)[2] for r in rows] == ["a", "b", "    a", "    b", "keep", "c", "d", "    c", "    d"]
    res = exhash("a\nb\n", [("%", "c", "x\ny\nz")])
    assert [r[0] for r in res.format_diff().splitlines()[2:]] == list("--+++")
    # A moved line shows as removed where it stood and added where it stands, from `m` and from `sort` alike.
    res = exhash("a\nb\nc\nd\ne\nf\n", [(f"{lnhash(4, 'd')},{lnhash(5, 'e')}", "m", lnhash(1, "a"))])
    rows = res.format_diff().splitlines()[2:]
    assert [r[0] + r.split("|", 2)[2] for r in rows] == [" a", "+d", "+e", " b", " c", "-d", "-e", " f"]
    rows = exhash("c\na\nb\n", [("%", "sort")]).format_diff().splitlines()[2:]
    assert [r[0] + r.split("|", 2)[2] for r in rows] == ["-c", " a", " b", "+c"]


def test_exhash_view():
    text = "foo\nbar\n"
    res = exhash(text, [])
    view = '\n'.join(f"{h}{l}" for h, l in zip(res["hashes"], res["lines"]))
    assert view == f'{lnhash(1, "foo")}foo\n{lnhash(2, "bar")}bar'

def test_exhash_result_hashes_match():
    text = "foo\nbar\n"
    res = exhash(text, [])
    for i, (h, line) in enumerate(zip(res["hashes"], res["lines"])): assert h == lnhash(i + 1, line)

def test_exhash_multiple_cmds():
    text = "a\nb\nc\n"
    a1, a3 = lnhash(1, "a"), lnhash(3, "c")
    res = exhash(text, [(a1, "s", "a", "A"), (a3, "s", "c", "C")])
    assert res["lines"] == ["A", "b", "C"]
    assert res["modified"] == [1, 3]

def test_exhash_rechecks_hash_before_each_command():
    text = "a\nb\nc\n"
    a2, a3 = lnhash(2, "b"), lnhash(3, "c")
    with pytest.raises(ValueError, match="stale"): exhash(text, [(a2, "i", "x"), (a3, "d")])

def test_exhash_payload_splits_at_each_newline():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    assert exhash(text, [(addr, "a", "")])["lines"] == ["a", "", "b"]
    assert exhash(text, [(addr, "a", "x\n")])["lines"] == ["a", "x", "", "b"]
    assert exhash(text, [(addr, "c", "")])["lines"] == ["", "b"]
    with pytest.raises(ValueError): exhash(text, [(addr, "a")])

def test_exhash_multiline_non_text_cmd_raises():
    text = "a\nb\n"
    addr = lnhash(1, "a")
    with pytest.raises(ValueError): exhash(text, [(addr, "d", "\nextra")])

def test_exhash_accepts_tuple_cmds():
    text = "a\nb\n"
    a1, a2 = lnhash(1, "a"), lnhash(2, "b")
    res = exhash(text, ((a1, "s", "a", "A"), (a2, "s", "b", "B")))
    assert res["lines"] == ["A", "B"]

def test_exhash_custom_delimiter():
    text = "a/b\n"
    addr = lnhash(1, "a/b")
    res = exhash(text, [(addr, "s", "a/b", "c/d")])
    assert res["lines"] == ["c/d"]


def test_exhash_substitute_backslash_fields():
    "No delimiter round-trip: trailing backslashes and delimiter-dense fields pass through verbatim"
    line = r"end with two \\"
    res = exhash(line + "\n", [(lnhash(1, line), "s", r"\\\\$", "\\")])
    assert res["lines"] == [r"end with two \\"[:-1]]                    # two trailing backslashes -> one
    line2 = "x"
    delims = "/@#~%=:;,+^!|"
    res = exhash(line2 + "\n", [(lnhash(1, line2), "s", "x", delims)])  # replacement uses every former delimiter
    assert res["lines"] == [delims]
    res = exhash("a\\b\n", [(lnhash(1, "a\\b"), "s", r"\\", "\\/")])
    assert res["lines"] == ["a\\/b"]                                    # backslash before a slash survives

def test_exhash_literal_newline_in_pattern():
    text = "foo\nbar\nbaz\n"
    a1, a2 = lnhash(1, "foo"), lnhash(2, "bar")
    res = exhash(text, [(f"{a1},{a2}", "s", "foo\nbar", "replaced")])
    assert res["lines"] == ["replaced", "baz"]

def test_exhash_literal_newline_in_replacement():
    text = "foobar\nbaz\n"
    addr = lnhash(1, "foobar")
    res = exhash(text, [(addr, "s", "foobar", "foo\nbar")])
    assert res["lines"] == ["foo", "bar", "baz"]

def test_file_exhash_read(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("hello\nworld\n")
    lines = lnhashview_file(str(f))
    assert len(lines) == 2
    assert "hello" in lines[0]

@pytest.mark.parametrize('newline', ['\r', '\r\n', '\n'])
def test_file_exhash_universal_newlines(tmp_path, newline):
    f = tmp_path/'test.txt'
    original = f'alpha{newline}beta{newline}'.encode()
    f.write_bytes(original)
    assert list(lnhashview_file(f)) == [f'{lnhash(1, "alpha")}alpha', f'{lnhash(2, "beta")}beta']
    assert file_exhash(f, inplace=False).changed == []
    file_exhash(f)
    assert f.read_bytes() == original
    cmd = (lnhash(2, 'beta'), 'c', 'BETA')
    assert file_exhash(f, cmd, inplace=False)[f].lines == ['alpha', 'BETA']
    file_exhash(f, cmd)
    assert f.read_bytes() == b'alpha\nBETA\n'

@pytest.mark.parametrize('separator', ['\u2028', '\u2029', '\x85', '\v', '\f'])
def test_file_exhash_unicode_separator_noop(tmp_path, separator):
    f = tmp_path/'test.txt'
    text = f'alpha{separator}beta\n'
    f.write_text(text)
    result = file_exhash(f, inplace=False)
    assert result.changed == []
    assert result[f].original_lines == result[f].lines == [text[:-1]]
    assert result.format_diff() == ''
    assert file_exhash(f) == "none: No changes."
    assert f.read_text() == text

def test_file_exhash_inplace(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("foo\nbar\n")
    addr = lnhash(1, "foo")
    diff = file_exhash(str(f), (addr, "s", "foo", "baz"), inplace=True)
    assert isinstance(diff, str)
    assert repr(diff) == str(diff)
    assert "+{}baz".format(lnhash(1, "baz")) in diff
    assert f.read_text() == "baz\nbar\n"

def test_file_exhash_inplace_creates_missing_file_from_empty_input(tmp_path):
    f = tmp_path / "new.txt"
    diff = file_exhash(str(f), ("0|AA|", "a", "hello"), inplace=True)
    assert f.read_text() == "hello\n"
    assert f"+{lnhash(1, 'hello')}hello" in diff

def test_file_exhash_returns_file_set_result(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("foo\nbar\n")
    addr = lnhash(1, "foo")
    res = file_exhash(str(f), (addr, "s", "foo", "baz"), inplace=False)
    assert res.default_path == str(f)
    assert res.changed == [str(f)]
    assert res[str(f)]["lines"] == ["baz", "bar"]
    assert f.read_text() == "foo\nbar\n"
    diff = res.format_diff()
    assert repr(diff) == str(diff)
    assert f"--- {f}" in diff
    assert f"+++ {f}" in diff
    assert f"+{lnhash(1, 'baz')}baz" in diff
    assert str(diff) in repr(res) and str(diff) in repr(res[str(f)])  # bare display shows the diff


def test_file_exhash_writes_by_default(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("foo\nbar\n")
    diff = file_exhash(str(f), (lnhash(1, "foo"), "s", "foo", "baz"))
    assert isinstance(diff, str) and f"+{lnhash(1, 'baz')}baz" in diff
    assert f.read_text() == "baz\nbar\n"



def test_file_exhash_accepts_variadic_commands(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("foo\nbar\n")
    addr = lnhash(1, "foo")
    diff = file_exhash(str(f), (addr, "s", "foo", "baz"), inplace=True)
    assert f.read_text() == "baz\nbar\n"
    assert f"+{lnhash(1, 'baz')}baz" in diff

def test_file_exhash_call_start_hashes_and_transfer_invalidation(tmp_path):
    a, b = tmp_path/"a.txt", tmp_path/"b.txt"
    a.write_text("one two\n")
    b.write_text("dest\n")
    addr = lnhash(1, "one two")
    file_exhash(a, (addr, "s", "one", "ONE"), (addr, "s", "two", "TWO"))
    assert a.read_text() == "ONE TWO\n"

    a.write_text("source\n")
    src = lnhash(1, "source")
    file_exhash(a, (src, "s", "source", "SOURCE"), (src, "t", f"{b}:0|AA|"), (src, "s", "SOURCE", "COPIED"))
    assert a.read_text() == "COPIED\n"
    assert b.read_text() == "SOURCE\ndest\n"

    a.write_text("source\n")
    b.write_text("dest\n")
    src, dest = lnhash(1, "source"), lnhash(1, "dest")
    cmds = ((f"{b}:{dest}", "s", "dest", "DEST"), (f"{a}:{src}", "t", f"{b}:0|AA|"), (f"{b}:{dest}", "d"))
    with pytest.raises(ValueError, match="changed since your view"): file_exhash(a, *cmds)
    assert a.read_text() == "source\n"
    assert b.read_text() == "dest\n"

def test_file_exhash_copies_to_file_qualified_destination(tmp_path):
    a, b = tmp_path / "a.txt", tmp_path / "b.txt"
    a.write_text("one\ntwo\n")
    b.write_text("alpha\n")
    cmd = (f"{a}:{lnhash(2, 'two')}", "t", f"{b}:0|AA|")
    res = file_exhash(str(a), cmd, inplace=False)
    assert res.changed == [str(b)]
    assert res[str(b)]["lines"] == ["two", "alpha"]
    assert a.read_text() == "one\ntwo\n"
    assert b.read_text() == "alpha\n"


def test_file_exhash_moves_to_missing_file(tmp_path):
    a, new = tmp_path / "a.txt", tmp_path / "new.txt"
    a.write_text("one\ntwo\n")
    cmd = (f"{a}:{lnhash(2, 'two')}", "m", f"{new}:0|AA|")
    diff = file_exhash(str(a), cmd, inplace=True)
    assert a.read_text() == "one\n"
    assert new.read_text() == "two\n"
    assert f"--- {a}" in diff
    assert f"+++ {new}" in diff

def test_file_exhash_two_spellings_of_one_file_edit_one_buffer(tmp_path, monkeypatch):
    monkeypatch.chdir(tmp_path)
    a = tmp_path / "a.txt"
    a.write_text("one\ntwo\nthree\n")
    # The default path is absolute. The move's destination names the same file relative to the working directory.
    file_exhash(str(a), (lnhash(3, "three"), "m", f"a.txt:{lnhash(1, 'one')}"), (lnhash(1, "one"), "s", "one", "ONE"))
    assert a.read_text() == "ONE\nthree\ntwo\n"


def test_file_exhash_writes_nothing_if_later_command_fails(tmp_path):
    a, b = tmp_path / "a.txt", tmp_path / "b.txt"
    a.write_text("foo\n")
    b.write_text("bar\n")
    cmd1 = (f"{a}:{lnhash(1, 'foo')}", "s", "foo", "FOO")
    cmd2 = (f"{b}:99|__|", "d")
    with pytest.raises(ValueError): file_exhash(str(a), cmd1, cmd2, inplace=True)
    assert a.read_text() == "foo\n"
    assert b.read_text() == "bar\n"


def test_file_exhash_rejects_missing_file_without_creation_address(tmp_path):
    missing = tmp_path / "missing.txt"
    with pytest.raises(FileNotFoundError): file_exhash(str(missing), ("%", "s", "foo", "bar"))
    assert not missing.exists()


def test_file_exhash_move_creates_missing_destination_parent(tmp_path):
    a = tmp_path / "a.txt"
    dest = tmp_path / "missing" / "new.txt"
    a.write_text("one\ntwo\n")
    cmd = (f"{a}:{lnhash(2, 'two')}", "m", f"{dest}:0|AA|")
    file_exhash(str(a), cmd, inplace=False)
    assert not dest.parent.exists()
    file_exhash(str(a), cmd)
    assert a.read_text() == "one\n"
    assert dest.read_text() == "two\n"


def test_file_exhash_accepts_escaped_colon_in_file_prefix(tmp_path):
    default = tmp_path / "default.txt"
    target = tmp_path / "weird:name.txt"
    default.write_text("unused\n")
    target.write_text("foo\n")
    prefix = str(target).replace("\\", "\\\\").replace(":", "\\:")
    cmd = (f"{prefix}:{lnhash(1, 'foo')}", "s", "foo", "bar")
    res = file_exhash(str(default), cmd, inplace=False)
    assert res.changed == [str(target)]
    assert res[str(target)]["lines"] == ["bar"]


def test_file_exhash_rejects_cross_file_source_range(tmp_path):
    a, b = tmp_path / "a.txt", tmp_path / "b.txt"
    a.write_text("a\n")
    b.write_text("b\n")
    cmd = (f"{a}:{lnhash(1, 'a')},{b}:{lnhash(1, 'b')}", "d")
    with pytest.raises(ValueError, match="one file or cell"): file_exhash(str(a), cmd)

def test_file_exhash_inplace_no_change_on_error(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("foo\nbar\n")
    with pytest.raises(ValueError): file_exhash(str(f), ("99|__|", "s", "x", "y"), inplace=True)
    assert f.read_text() == "foo\nbar\n"

def test_lnhashview_start_end():
    lines = lnhashview("a\nb\nc\nd", start=2, end=3)
    assert len(lines) == 2
    assert "b" in lines[0]
    assert "c" in lines[1]
    assert lines[0].startswith("2|")
    assert lines[1].startswith("3|")

def test_lnhashview_start_only():
    lines = lnhashview("a\nb\nc", start=2)
    assert len(lines) == 2
    assert lines[0].startswith("2|")

def test_lnhashview_end_only():
    lines = lnhashview("a\nb\nc", end=2)
    assert len(lines) == 2
    assert lines[0].startswith("1|")
    assert lines[1].startswith("2|")

def test_lnhashview_file_start_end(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("a\nb\nc\nd\n")
    lines = lnhashview_file(str(f), start=2, end=3)
    assert len(lines) == 2
    assert lines[0].startswith("2|")
    assert lines[1].startswith("3|")

def test_lnhashview_file_clamps_end_past_eof(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("a\nb\nc\n")
    lines = lnhashview_file(str(f), start=1, end=260)
    assert len(lines) == 3
    assert lines[0].startswith("1|")
    assert lines[-1].startswith("3|")


def test_file_exhash_accepts_padded_range_addresses(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("a\nb\nc\n")
    res = file_exhash(str(f), (f" {lnhash(1, 'a')}, {lnhash(2, 'b')}", "d"), inplace=False)
    assert res[str(f)]["lines"] == ["c"]


def test_tilde_expansion(tmp_path, monkeypatch):
    import json
    monkeypatch.setenv("HOME", str(tmp_path))
    (tmp_path / "f.txt").write_text("foo\nbar\n")
    assert "foo" in lnhashview_file("~/f.txt")[0]
    file_exhash("~/f.txt", (lnhash(1, "foo"), "s", "foo", "baz"))
    assert (tmp_path / "f.txt").read_text() == "baz\nbar\n"
    file_exhash("~/f.txt", (r"~/new/dir/g.txt:0|AA|", "a", "hi"))
    assert (tmp_path / "new/dir/g.txt").read_text() == "hi\n"
    nb = dict(cells=[dict(id="abc", cell_type="code", source="x=1\n", metadata={})], metadata={}, nbformat=4, nbformat_minor=5)
    (tmp_path / "nb.ipynb").write_text(json.dumps(nb))
    assert "x=1" in lnhashview_cell("~/nb.ipynb", "abc")[0]
    cell_exhash("~/nb.ipynb", "abc", (lnhash(1, "x=1"), "s", "x=1", "x=2"))
    assert json.loads((tmp_path / "nb.ipynb").read_text())["cells"][0]["source"] == "x=2\n"


def test_missing_path_error_messages(tmp_path):
    with pytest.raises(FileNotFoundError, match=r'0\|AA\|'): file_exhash(str(tmp_path/'absent.txt'), ("%", "s", "foo", "bar"))
    with pytest.raises(FileNotFoundError, match='notebook'): cell_exhash(str(tmp_path/'absent.ipynb'), 'ab12', ("1|vN|", "c", "hi"))

def test_unexpanded_ipython_variable_is_named_in_path_errors(tmp_path):
    "An undefined {name}/$name in a %%exhash line reaches us as literal text, so say so instead of blaming the directory"
    for p in ('{impdir}/DEV.md', '$impdir/DEV.md', '${impdir}/DEV.md'):
        with pytest.raises(FileNotFoundError, match='unexpanded IPython variable'): file_exhash(p, ("0|AA|", "a", "hi"))
    with pytest.raises(FileNotFoundError, match='unexpanded IPython variable'):
        cell_exhash('{nbdir}/nb.ipynb', 'ab12', ("1|vN|", "c", "hi"))
    with pytest.raises(FileNotFoundError) as e:   # an ordinary missing path keeps the plain message
        file_exhash(str(tmp_path/'absent.txt'), ("%", "s", "foo", "bar"))
    assert 'unexpanded IPython variable' not in str(e.value)

def test_truncate_diff():
    short = "--- a\n+++ a\n+1|vN|x\n"
    assert truncate_diff(short) == short
    long_line = "x" * 200
    assert repr(exhash('', [('0|AA|', 'a', long_line)])).splitlines()[-1] == ('+' + lnhash(1, long_line) + long_line)[:MAXLEN] + '…'
    many = "\n".join(f"+{i}|vN|line {i}" for i in range(1, 41)) + "\n"
    t = truncate_diff(many)
    lines = t.splitlines()
    assert len(lines) == 16 and lines[-1] == "…25 lines elided…"
    assert lines[:15] == many.splitlines()[:15]
    assert truncate_diff("") == ""
    assert truncate_diff(many, max_lines=40) == many
    r = exhash("\n".join(f"x{i}" for i in range(40)) + "\n", [("%", "s", "x", "y", "g")])
    assert "lines elided…" in repr(r) and "lines elided" not in str(r)
    full = r.format_diff().splitlines()
    assert truncate_diff(r.format_diff()).splitlines() == full[:9] + ["…33 lines elided…"] + full[42:48] + ["…34 lines elided…"]
    assert truncate_diff(many, max_lines=0) == "…40 lines elided…\n"

def test_format_diff_maxlen():
    "Capped rows of a changed pair start just before their first difference, so the edit stays visible."
    long = 'word '*60 + 'TARGET ' + 'tail '*30
    text = f'first\n{long}\nlast\n'
    addr = lnhash(2, long)
    for cmd in [(addr, 's', 'TARGET', 'CHANGED'), (addr, 'c', long.replace('TARGET', 'CHANGED'))]:
        res = exhash(text, [cmd])
        assert '-' + addr + long in res.format_diff().splitlines()       # uncapped by default
        rows = {l[0]: l for l in res.format_diff(maxlen=MAXLEN).splitlines()[2:]}
        assert rows['-'].startswith('-' + addr + '…') and 'TARGET' in rows['-']
        assert rows['+'].startswith('+' + lnhash(2, res.lines[1]) + '…') and 'CHANGED' in rows['+']
        assert all(len(rows[t]) == MAXLEN+1 and rows[t].endswith('…') for t in '+-')
        assert 'TARGET' in repr(res) and 'CHANGED' in repr(res)
    rows = exhash(text, [(addr, 's', 'word', 'WORD')]).format_diff(maxlen=MAXLEN).splitlines()
    assert ('+' + lnhash(2, 'WORD' + long[4:]) + 'WORD word') in rows[4]  # a change near the start keeps the line's head

def test_exhash_substitute_unknown_group_fails():
    "Unknown/invalid $refs in a replacement fail loudly instead of silently substituting nothing."
    text = "abc\n"
    addr = lnhash(1, "abc")
    with pytest.raises(ValueError, match="1foo"):     # greedy name parse: probably meant ${1}foo
        exhash(text, [(addr, "s", "(b)", "x$1foo")])
    with pytest.raises(ValueError, match=r"\$\$"):    # unknown name, message teaches the escape
        exhash(text, [(addr, "s", "b", "x$9y")])
    with pytest.raises(ValueError, match="nope"): exhash(text, [(addr, "s", "(?P<num>b)", "${nope}")])
    with pytest.raises(ValueError):                   # numeric ref beyond the group count
        exhash(text, [(addr, "s", "(b)", "$2")])

def test_exhash_substitute_valid_refs_still_work():
    "The strict check must not reject anything the template grammar makes valid."
    text = "abc\n"
    addr = lnhash(1, "abc")
    assert exhash(text, [(addr, "s", "(b)", "${1}oo")])["lines"] == ["abooc"]
    assert exhash(text, [(addr, "s", "b", "$$x")])["lines"] == ["a$xc"]      # $$ escape: no group involved
    assert exhash(text, [(addr, "s", "b", "x$ y")])["lines"] == ["ax$ yc"]   # $ before non-name char is literal
    assert exhash(text, [(addr, "s", "b", "$0!")])["lines"] == ["ab!c"]      # $0! parses as name "0" + "!"


def test_file_exhash_print_only_returns_bare_view_and_writes_nothing(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("".join(f"line {i}\n" for i in range(1, 13)))
    out = file_exhash(str(f), (lnhash(2, "line 2"), "p"), (lnhash(11, "line 11"), "p"))
    assert str(out) == " 2|dn|line 2\n11|gI|line 11\n"   # padded like lnhashview, no tag, no headers
    assert f.read_text() == "".join(f"line {i}\n" for i in range(1, 13))
    whole = file_exhash(str(f), ("%", "p"))
    assert str(whole) == "\n".join(lnhashview_file(str(f))) + "\n"


def test_file_exhash_print_bypasses_truncation(tmp_path):
    f = tmp_path / "big.txt"
    f.write_text("".join(f"row {i}\n" for i in range(1, 41)))
    assert len(str(file_exhash(str(f), ("%", "p"))).splitlines()) == 40


def test_file_exhash_prints_full_lines_after_the_diff(tmp_path):
    f = tmp_path / "test.txt"
    long = "x" * 300
    f.write_text(f"short\n{long}\n")
    out = str(file_exhash(str(f), (lnhash(1, "short"), "s", "short", "SHORT"), (lnhash(2, long), "p")))
    diff, printed = out.split("# printed\n")
    assert f"+{lnhash(1, 'SHORT')}SHORT" in diff.splitlines()
    assert long not in diff
    assert printed == f"{lnhash(2, long)}{long}\n"
    assert f.read_text() == f"SHORT\n{long}\n"


def test_file_exhash_printed_marks_follow_later_edits(tmp_path):
    f = tmp_path / "test.txt"
    f.write_text("a\nb\nc\n")
    res = file_exhash(str(f), (lnhash(3, "c"), "p"), ("0|AA|", "a", "zero"), inplace=False)
    assert res[str(f)]["lines"] == ["zero", "a", "b", "c"]
    assert res[str(f)].printed == [4]   # the printed line moved down with the insert
    assert res.printed == [str(f)] and res.changed == [str(f)]


def test_file_exhash_groups_printed_targets_with_headers(tmp_path):
    a, b = tmp_path / "a.txt", tmp_path / "b.txt"
    a.write_text("alpha\nbeta\n")
    b.write_text("gamma\n")
    out = str(file_exhash(str(a), (f"{a}:2|{line_hash('beta')}|", "p"), (f"{b}:1|{line_hash('gamma')}|", "p")))
    assert out == f"# file {a}\n{lnhash(2, 'beta')}beta\n# file {b}\n{lnhash(1, 'gamma')}gamma\n"
    assert a.read_text() == "alpha\nbeta\n" and b.read_text() == "gamma\n"


def test_cell_exhash_print_only_returns_bare_view_and_writes_nothing(tmp_path):
    import json
    nb = dict(cells=[dict(id="abc123", cell_type="code", source="x = 1\ny = 2\nz = 3", metadata={}),
        dict(id="def456", cell_type="code", source="a = 10\nb = 20", metadata={})],
        metadata={}, nbformat=4, nbformat_minor=5)
    p = tmp_path / "nb.ipynb"
    p.write_text(json.dumps(nb))
    before = p.read_text()
    out = cell_exhash(str(p), "abc123", (lnhash(2, "y = 2"), "p"))
    assert str(out) == "\n".join(lnhashview_cell(str(p), "abc123", 2, 2)) + "\n"
    assert p.read_text() == before
    assert cell_exhash(str(p), "abc123") == "none: No changes."
    grouped = str(file_exhash(str(p), (f"{p}:abc123:{lnhash(3, 'z = 3')}", "p"), (f"{p}:def456:{lnhash(1, 'a = 10')}", "p")))
    assert grouped == f"# cell abc123\n{lnhash(3, 'z = 3')}z = 3\n# cell def456\n{lnhash(1, 'a = 10')}a = 10\n"


def test_file_exhash_print_takes_bare_line_numbers_in_qualified_addresses(tmp_path):
    import json
    nb = dict(cells=[dict(id="9f8e", cell_type="code", source="x = 1\ny = 2\nz = 3", metadata={})], metadata={}, nbformat=4, nbformat_minor=5)
    p = tmp_path / "nb.ipynb"
    p.write_text(json.dumps(nb))
    a = tmp_path / "a.txt"
    a.write_text("alpha\nbeta\n")
    # the cell ID starts with a digit, so `9` must not be read as the address
    out = str(file_exhash(str(a), ("2", "p"), (f"{p}:9f8e:2,3", "p")))
    assert out == f"# file {a}\n{lnhash(2, 'beta')}beta\n# cell 9f8e\n{lnhash(2, 'y = 2')}y = 2\n{lnhash(3, 'z = 3')}z = 3\n"


def test_file_exhash_optional_path_and_print_clamping(tmp_path):
    a, b = tmp_path / "a.txt", tmp_path / "b.txt"
    a.write_text("alpha\nbeta\n")
    b.write_text("gamma\n")
    out = str(file_exhash((f"{a}:1,50", "p"), (f"{b}:1,10", "p")))
    assert out == f"# file {a}\n{lnhash(1, 'alpha')}alpha\n{lnhash(2, 'beta')}beta\n# file {b}\n{lnhash(1, 'gamma')}gamma\n"
    assert str(file_exhash((f"{a}:1,50", "g", "beta", ("p",)))) == f"{lnhash(2, 'beta')}beta\n"
    with pytest.raises(ValueError, match="unqualified address requires a default path"): file_exhash(("1,2", "p"))
    with pytest.raises(ValueError, match="out of range"): file_exhash((f"{a}:5,10", "p"))
    with pytest.raises(ValueError, match="out of range"): file_exhash(str(a), (f"{lnhash(1, 'alpha')},50|AA|", "d"))
    file_exhash((f"{a}:{lnhash(2, 'beta')}", "m", f"{b}:$"))
    assert a.read_text() == "alpha\n" and b.read_text() == "gamma\nbeta\n"


def test_journal_records_each_write(tmp_path, monkeypatch):
    "With `EXHASH_JOURNAL` set, each write records its changed files and cells in its author's file, before writing."
    import json
    from exhash import journal
    jdir, f = tmp_path/'journal', tmp_path/'t.py'
    f.write_text('a\nb\nc\n')
    file_exhash(str(f), (lnhash(2, 'b'), 'c', 'B'))
    assert not jdir.exists(), 'nothing is recorded without EXHASH_JOURNAL'
    monkeypatch.setenv('EXHASH_JOURNAL', str(jdir))
    monkeypatch.setenv('EXHASH_AUTHOR', 'fork/1')
    file_exhash(str(f), (lnhash(3, 'c'), 'a', 'd\ne'), (lnhash(1, 'a'), 'd'))
    nb = tmp_path/'nb.ipynb'
    nb.write_text(json.dumps(dict(cells=[dict(id='abc', cell_type='code', source='x=1\n', metadata={})], metadata={}, nbformat=4, nbformat_minor=5)))
    cell_exhash(str(nb), 'abc', (lnhash(1, 'x=1'), 's', 'x=1', 'x=2'))
    file_exhash(str(f), ('%', 'p'))
    monkeypatch.setenv('EXHASH_AUTHOR', 'main')
    file_exhash(str(f), ('$', 'd'))
    assert sorted(p.name for p in jdir.iterdir()) == ['fork_1.jsonl', 'main.jsonl']
    j = journal(jdir, author='fork/1')
    assert [(r['path'], r['cell'], r['added'], r['removed']) for r in j] == [(str(f), None, 2, 1), (str(nb), 'abc', 1, 1)]
    assert [l[:2] for l in j[0]['diff'].splitlines()[2:]] == ['-1', '--', '+3', '+4']
    assert j.stat() == {str(f): (2, 1), str(nb): (1, 1)} and j.stat().total == (3, 2)
    assert j.stat(count=len) == j.stat() and j.stat(count=lambda ls: sum(l in ('e', 'x=2') for l in ls)) == {str(f): (1, 0), str(nb): (1, 0)}
    assert journal(jdir).stat().total == (3, 3) and len(journal(jdir, since=float('inf'))) == 0
    bad = tmp_path/'notadir'
    bad.write_text('')
    monkeypatch.setenv('EXHASH_JOURNAL', str(bad))
    with pytest.raises(OSError): file_exhash(str(f), ('$', 'd'))
    assert f.read_text() == 'B\nc\nd\n', 'a journal that cannot be written stops the edit'

