"""Probe the effective rule, root and severity using only official local Theme Check."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

p = argparse.ArgumentParser()
p.add_argument("shopify",type=Path)
args = p.parse_args()
cli = args.shopify.resolve()
repo = Path(__file__).resolve().parents[2]
with tempfile.TemporaryDirectory(prefix="composer-policy-probe-") as tmp:
    root = Path(tmp).resolve()
    theme, outside = root/"payload", root/"control"
    env = {"PATH":os.environ["PATH"],"HOME":str(root),"SHOPIFY_CLI_NO_ANALYTICS":"1"}
    version = subprocess.check_output([cli,"version"],cwd=root,env=env,text=True).strip()
    shutil.copytree(repo/"tests/testdata/minimal-theme",theme)
    (theme/"snippets").mkdir()
    (theme/"snippets/notice.liquid").write_text("plain text\n")
    (theme/"locales").mkdir(exist_ok=True)
    outside.mkdir()
    cfg = outside/"profile.yml"
    rows = []
    cases = {"0":"error","1":"warning","2":"info","error":"error","warning":"warning",
             "info":"info","suggestion":"warning","style":"info","disabled":None}
    for value,expected in cases.items():
        option = "enabled: false" if value == "disabled" else "enabled: true\n  severity: "+value
        cfg.write_text("OrphanedSnippet:\n  "+option+"\n")
        proc = subprocess.run([cli,"theme","check","--path",theme,"--config",cfg,"--output","json",
                               "--fail-level","error","--no-input"],cwd=root,env=env,capture_output=True,text=True)
        data = json.loads(proc.stdout)
        issues = ([(r["path"],i) for r in data for i in r["offenses"]] if isinstance(data,list)
                  else [(i["filePath"],i) for i in data["issues"]])
        actual = []
        for name,issue in issues:
            rel = Path(name).relative_to(theme).as_posix()
            if issue["check"]=="OrphanedSnippet":
                assert rel == "snippets/notice.liquid", rel
                actual.append(issue["severity"])
        assert actual == ([expected] if expected else []), (value,actual)
        assert (proc.returncode != 0) == (expected=="error")
        rows.append({"setting":value,"observed":actual,"exit":proc.returncode})
    print(json.dumps({"shopify":version,"native_external_config":rows},indent=2))
