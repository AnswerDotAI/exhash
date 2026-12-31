"CLI behavior for the `exhash` and `lnhashview` console scripts (ported from tests/cli.rs)."
import subprocess

from exhash import lnhash


def run(args, input=""): return subprocess.run(["exhash", *args], input=input, text=True, capture_output=True)
def runlv(args): return subprocess.run(["lnhashview", *args], input="", text=True, capture_output=True)

def diff(path, body): return f"--- {path}\n+++ {path}\n{body}"


def test_lnhashview_basic_and_range(tmp_path):
    f = tmp_path / "f.txt"
    f.write_bytes(b"alpha\rbeta\r\n\ngamma\n")
    out = runlv([str(f)])
    assert out.returncode == 0
    assert out.stdout == "".join(s + "\n" for s in (
        f"{lnhash(1, 'alpha')}alpha", f"{lnhash(2, 'beta')}beta",
        f"{lnhash(3, '')}", f"{lnhash(4, 'gamma')}gamma"))
    assert runlv([str(f), "2"]).stdout == f"{lnhash(2, 'beta')}beta\n"
    out = runlv([str(f), "2", "3"])
    assert out.stdout == f"{lnhash(2, 'beta')}beta\n{lnhash(3, '')}\n"
    out = runlv([str(f), "2", "260"])
    assert out.stdout == "".join(s + "\n" for s in (
        f"{lnhash(2, 'beta')}beta", f"{lnhash(3, '')}", f"{lnhash(4, 'gamma')}gamma"))

def test_inplace_substitute(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("foo\nbar\n")
    out = run([str(f), f"{lnhash(1, 'foo')}s/foo/baz/"])
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -1,2 +1,2 @@\n-foo\n+baz\n bar\n")
    assert f.read_text() == "baz\nbar\n"
    link = tmp_path / "link.txt"
    link.symlink_to(f)
    assert run([str(link), f"{lnhash(1, 'baz')}s/baz/qux/"]).returncode == 0
    assert link.is_symlink() and f.read_text() == "qux\nbar\n"

def test_inplace_transliterate(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("abc\ncab\n")
    out = run([str(f), f"{lnhash(1, 'abc')}y/abc/ABC/"])
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -1,2 +1,2 @@\n-abc\n+ABC\n cab\n")
    assert f.read_text() == "ABC\ncab\n"

def test_delimited_fields(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a/b 12\n")
    out = run([str(f), f"{lnhash(1, 'a/b 12')}s/a\\/b \\d+/x/"])  # only the escaped delimiter loses its backslash
    assert out.returncode == 0, out.stderr
    assert f.read_text() == "x\n"
    run([str(f), f"{lnhash(1, 'x')}y/x/y"])  # the last field needs no closing delimiter
    assert f.read_text() == "y\n"
    assert run([str(f), f"{lnhash(1, 'y')}s/y"]).returncode != 0  # an unterminated pattern fails

def test_dry_run_does_not_write(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("foo\nbar\n")
    out = run(["--dry-run", str(f), f"{lnhash(1, 'foo')}s/foo/baz/"])
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -1,2 +1,2 @@\n-foo\n+baz\n bar\n")
    assert f.read_text() == "foo\nbar\n"

def test_custom_sw_option(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\n")
    out = run(["--sw", "2", str(f), f"{lnhash(1, 'a')}>1"])
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -1 +1 @@\n-a\n+  a\n")
    assert f.read_text() == "  a\n"

def test_rejects_stale_lnhash(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("hello\nworld\n")
    cmd = f"{lnhash(1, 'hello')}d"
    f.write_text("HELLO\nworld\n")
    out = run([str(f), cmd])
    assert out.returncode != 0
    assert f.read_text() == "HELLO\nworld\n"

def test_stacks_call_start_hash_between_commands(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\nb\n")
    a1 = lnhash(1, "a")
    out = run([str(f), f"{a1}s/a/A/", f"{a1}d"])
    assert out.returncode == 0
    assert f.read_text() == "b\n"

def test_percent_join_whole_file(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\nb\nc\n")
    out = run([str(f), "%j"])
    assert out.returncode == 0
    assert "+a b c" in out.stdout
    assert "-b" in out.stdout
    assert "-c" in out.stdout
    assert f.read_text() == "a b c\n"

def test_dollar_deletes_last_line(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\nb\nc\n")
    out = run([str(f), "$d"])
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -2,2 +2 @@\n b\n-c\n")
    assert f.read_text() == "a\nb\n"

def test_move_to_last_line_destination(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\nb\nc\n")
    out = run([str(f), f"{lnhash(1, 'a')}m$"])
    assert out.returncode == 0
    assert "+a" in out.stdout
    assert f.read_text() == "b\nc\na\n"

def test_print_takes_bare_line_numbers(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\nb\nc")  # no final newline: a call that changes nothing must leave the bytes alone
    out = run([str(f), "2,3p"])
    assert out.returncode == 0
    assert out.stdout == f"{lnhash(2, 'b')}b\n{lnhash(3, 'c')}c\n"
    assert run([str(f), "2d"]).returncode != 0
    assert f.read_text() == "a\nb\nc"

def test_multiline_append_from_stdin(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\n")
    out = run([str(f), f"{lnhash(1, 'a')}a"], input="x\ny\n")
    assert out.returncode == 0
    assert "+x" in out.stdout
    assert "+y" in out.stdout
    assert f.read_text() == "a\nx\ny\n"
    out = run([str(f), f"{lnhash(1, 'a')}a", "$a"], input="z\n")
    assert out.returncode == 2 and "only one command" in out.stderr and f.read_text() == "a\nx\ny\n"

def test_inline_change_from_arg(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("old\n")
    out = run([str(f), f"{lnhash(1, 'old')}c    new"])
    assert out.returncode == 0
    assert "-old" in out.stdout
    assert "+    new" in out.stdout
    assert f.read_text() == "    new\n"

def test_creates_missing_file_with_zero_append(tmp_path):
    f = tmp_path / "new.txt"
    for cmds in ([], ["1|AA|d"], ["%s/a/b/"]):
        out = run([str(f), *cmds])
        assert out.returncode == 2 and "file not found" in out.stderr and not f.exists()
    out = run([str(f), "0|AA|a"], input="first line\n")
    assert out.returncode == 0
    assert out.stdout == diff(f, "@@ -0,0 +1 @@\n+first line\n")
    assert f.read_text() == "first line\n"

def test_multiline_stdin_is_literal(tmp_path):
    f = tmp_path / "f.txt"
    f.write_text("a\n")
    out = run([str(f), f"{lnhash(1, 'a')}a"], input=".\n..\n")
    assert out.returncode == 0
    assert f.read_text() == "a\n.\n..\n"

def test_rejects_binary_file(tmp_path):
    f = tmp_path / "f.bin"
    f.write_bytes(b"a\0b\n")
    assert run([str(f)]).returncode != 0
    lv = runlv([str(f)])
    assert lv.returncode != 0 and "binary file rejected" in lv.stderr

def test_stdin_mode_edits_and_prints_full_file():
    out = run(["--stdin", "-", f"{lnhash(1, 'foo')}s/foo/baz/"], input="foo\nbar\n")
    assert out.returncode == 0
    assert out.stdout == f'{lnhash(1, "baz")}baz\n{lnhash(2, "bar")}bar\n'
    out = run(['--stdin', '-', '%c'], input='foo\n')
    assert out.returncode == 2 and '--stdin' in out.stderr

def test_open_stdin_as_markdown():
    out = subprocess.run(['exhash-open','-','--nums'], input='https://\n# Local\n', text=True, capture_output=True)
    assert out.returncode == 0 and '2: # Local' in out.stdout

def test_tilde_expansion(tmp_path):
    import os, subprocess
    env = {**os.environ, "HOME": str(tmp_path)}
    f = tmp_path / "f.txt"
    f.write_text("foo\nbar\n")
    out = subprocess.run(["lnhashview", "~/f.txt"], text=True, capture_output=True, env=env)
    assert out.returncode == 0 and "foo" in out.stdout
    out = subprocess.run(["exhash", "~/f.txt", f"{lnhash(1, 'foo')}s/foo/baz/"], input="", text=True, capture_output=True, env=env)
    assert out.returncode == 0
    assert f.read_text() == "baz\nbar\n"
