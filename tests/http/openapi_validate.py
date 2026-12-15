"""SDK01 (porte G3): the OpenAPI description served by the service is the
one in the repository, and conforms to OpenAPI 3.1 according to a pinned
validator (openapi-spec-validator, tests/http/openapi-requirements.txt).
Every route of the router is described, and nothing else.

Usage: python openapi_validate.py URL REPO
"""
import json
import re
import sys
import urllib.request

from openapi_spec_validator import validate
from openapi_spec_validator.versions import consts  # noqa: F401 (import check)

url, repo = sys.argv[1], sys.argv[2]
served = json.load(urllib.request.urlopen(url + "/v1/openapi.json", timeout=30))
with open(repo + "/crates/gpv-server/openapi.json", encoding="utf-8") as f:
    stored = json.load(f)
assert served == stored, "served description differs from the repository"
validate(served)  # raises OpenAPIValidationError on any violation
# Routes of the router (main.rs) against the paths described.
src = open(repo + "/crates/gpv-server/src/main.rs", encoding="utf-8").read()
routes = set(re.findall(r'\.route\(\s*"(/[^"]*)"', src))
paths = set(served["paths"])
# The page of the interface (/ui and its two files) is not part of the API.
routes -= {"/ui", "/ui/app.js", "/ui/app.css"}
assert routes == paths, f"router only: {sorted(routes - paths)}; description only: {sorted(paths - routes)}"
print(f"OK: OpenAPI {served['openapi']} valid (openapi-spec-validator 0.9.0), {len(paths)} paths, same as the router")

# Review 2026-12-10, API-5/8: the answers the acceptance received
# (tests/http/test_http.py, GPV_RECORD) against the description. Every
# status met must be declared for its route, and a JSON body must match
# the schema declared for it.
if len(sys.argv) > 3:
    from jsonschema import Draft202012Validator

    def template(path):
        for p in paths:
            if re.fullmatch(re.sub(r"\{[^}]+\}", "[^/]+", p), path):
                return p
        return None

    def response(op, status):
        r = op["responses"].get(str(status))
        if r and "$ref" in r:
            r = served["components"]["responses"][r["$ref"].rsplit("/", 1)[1]]
        return r

    seen, problems = set(), []
    with open(sys.argv[3], encoding="utf-8") as f:
        records = [json.loads(line) for line in f if line.strip()]
    for rec in records:
        p = template(rec["path"])
        if p is None:  # unknown route: the 404 envelope
            if rec["body"] is not None:
                schema = {"components": served["components"], "$ref": "#/components/schemas/Error"}
                for e in Draft202012Validator(schema).iter_errors(rec["body"]):
                    problems.append(f"{rec['method']} {rec['path']} {rec['status']}: {e.message}")
            continue
        op = served["paths"][p].get(rec["method"].lower())
        if op is None:
            if rec["status"] != 405:
                problems.append(f"{rec['method']} {p}: method not described, status {rec['status']}")
            op = {"responses": {"405": {"$ref": "#/components/responses/E405"}}}
        r = response(op, rec["status"])
        key = (rec["method"], p, rec["status"])
        if r is None:
            problems.append(f"{rec['method']} {p}: status {rec['status']} not declared")
            continue
        seen.add(key)
        if rec["body"] is None:
            continue
        content = r.get("content", {}).get(rec["content_type"])
        if content is None:
            problems.append(f"{rec['method']} {p} {rec['status']}: {rec['content_type']} not declared")
            continue
        schema = {"components": served["components"], "allOf": [content["schema"]]}
        for e in Draft202012Validator(schema).iter_errors(rec["body"]):
            where = "/".join(str(x) for x in e.absolute_path)
            problems.append(f"{rec['method']} {p} {rec['status']} at {where or '.'}: {e.message[:200]}")
    for line in sorted(set(problems)):
        print("FAIL:", line)
    assert not problems, f"{len(set(problems))} answers outside the contract"
    print(f"OK: {len(records)} answers ({len(seen)} route and status pairs) match the contract")
