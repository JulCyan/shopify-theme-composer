"""Verify only offline help/flag surfaces for a pinned Shopify CLI; never contact a store."""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

FLAGS = {"list": "store auth-alias json", "info": "store auth-alias theme json",
         "pull": "store auth-alias theme path", "push": "store auth-alias path theme json development development-context unpublished only ignore no-input nodelete",
         "dev": "store auth-alias theme path host port nodelete only ignore no-input theme-editor-sync reconciliation-strategy live-reload",
         "check": "path config output fail-level no-input"}
p = argparse.ArgumentParser()
p.add_argument("shopify",type=Path)
args = p.parse_args()
with tempfile.TemporaryDirectory(prefix="composer-shopify-help-") as temp:
    env={"PATH":os.environ["PATH"],"HOME":temp,"SHOPIFY_CLI_NO_ANALYTICS":"1","NO_COLOR":"1","COLUMNS":"180"}
    cli=args.shopify.resolve()
    version=subprocess.check_output([cli,"version"],cwd=temp,env=env,text=True).strip()
    missing={}
    for command, flags in FLAGS.items():
        help_text=subprocess.check_output([cli,"theme",command,"--help"],cwd=temp,env=env,text=True)
        present=set(re.findall(r"--([a-z][a-z0-9-]*)",help_text))
        missing[command]=sorted(set(flags.split())-present)
    print(json.dumps({"version":version,"flags":FLAGS,"missing":missing},indent=2))
    if any(missing.values()):
        raise SystemExit("missing adapter flags")
