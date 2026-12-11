#!/usr/bin/env bash
# Starts a real Cribl in Docker, builds pack `reference` through the REST API,
# exports it to tests/fixtures/reference/reference.crbl, and removes the container.
# Idempotent: any previous container of the same name is removed first.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
IMAGE="$(tr -d '[:space:]' < "$ROOT/tests/e2e/CRIBL_IMAGE")"
OUT="${1:-$ROOT/tests/fixtures/reference/reference.crbl}"
NAME=cribl-reference-export
PORT=19000
API="http://localhost:$PORT/api/v1"
NEWPW='Crbl-Packer-1!'   # only used if Cribl forces a first-login password change
WORK="$(mktemp -d)"

cleanup() { docker rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

docker rm -f "$NAME" >/dev/null 2>&1 || true
docker run -d --name "$NAME" -p "$PORT:9000" "$IMAGE" >/dev/null

echo "waiting for Cribl health..."
for _ in $(seq 90); do
  curl -sf "$API/health" >/dev/null 2>&1 && break
  sleep 2
done
curl -sf "$API/health" >/dev/null || { echo "Cribl did not become healthy" >&2; exit 1; }

JSON='content-type: application/json'
token_of() { sed -n 's/.*"token":"\([^"]*\)".*/\1/p'; }

login() {  # $1 = password
  curl -s -XPOST "$API/auth/login" -H "$JSON" \
    -d "{\"username\":\"admin\",\"password\":\"$1\"}"
}

RESP="$(login admin)"
TOKEN="$(printf '%s' "$RESP" | token_of)"
[ -n "$TOKEN" ] || { echo "login failed: $RESP" >&2; exit 1; }
AUTH="Authorization: Bearer $TOKEN"
if printf '%s' "$RESP" | grep -q '"forcePasswordChange":true'; then
  curl -sf -XPATCH "$API/system/users/admin" -H "$AUTH" -H "$JSON" -d \
    "{\"id\":\"admin\",\"username\":\"admin\",\"first\":\"admin\",\"last\":\"admin\",\"email\":\"admin\",\"roles\":[\"admin\"],\"disabled\":false,\"password\":\"$NEWPW\"}" >/dev/null
fi

# /health goes green before all API handlers are registered; wait for a real one.
for _ in $(seq 60); do
  [ "$(curl -s -o /dev/null -w '%{http_code}' "$API/system/inputs" -H "$AUTH")" = 200 ] && break
  sleep 2
done

post() {  # method path json-body
  local code
  code="$(curl -s -o "$WORK/resp" -w '%{http_code}' -X"$1" "$API$2" -H "$AUTH" -H "$JSON" -d "$3")"
  case "$code" in 2*) ;; *) echo "request failed ($code): $1 $2" >&2; cat "$WORK/resp" >&2; exit 1 ;; esac
}
P="/p/reference"

# 1. the pack
post POST /packs '{"id":"reference","description":"Reference pack","version":"1.0.0","displayName":"Reference"}'

# 2. lookup: upload bytes (returns a temp filename), then register it
printf 'hostname,owner\nweb01,team-a\ndb01,team-b\n' > "$WORK/hosts.csv"
UP="$(curl -sf -XPUT "$API$P/system/lookups?filename=hosts.csv" -H "$AUTH" \
  -H 'content-type: text/csv' --data-binary @"$WORK/hosts.csv")"
TMPNAME="$(printf '%s' "$UP" | sed -n 's/.*"filename":"\([^"]*\)".*/\1/p')"
[ -n "$TMPNAME" ] || { echo "lookup upload failed: $UP" >&2; exit 1; }
post POST "$P/system/lookups" "{\"id\":\"hosts.csv\",\"fileInfo\":{\"filename\":\"$TMPNAME\"}}"

# 3. pack variable
post POST "$P/lib/vars" '{"id":"env_tag","type":"string","value":"'"'prod'"'","description":"environment tag"}'

# 4. pipelines
post POST "$P/pipelines" '{"id":"inner","conf":{"output":"default","streamtags":[],"groups":{"g1":{"name":"Group One","description":"first group","disabled":false}},"asyncFuncTimeout":1000,"functions":[
 {"id":"eval","filter":"true","disabled":false,"groupId":"g1","conf":{"add":[{"disabled":false,"name":"inner_ran","value":"true"}]}},
 {"id":"eval","filter":"true","disabled":false,"final":true,"conf":{"add":[{"disabled":false,"name":"inner_final","value":"true"}]}}]}}'

post POST "$P/pipelines" '{"id":"outer","conf":{"output":"default","streamtags":[],"asyncFuncTimeout":1000,"functions":[
 {"id":"eval","filter":"true","disabled":false,"conf":{"add":[{"disabled":false,"name":"outer_before","value":"true"},{"disabled":false,"name":"tag","value":"C.vars.env_tag"}]}},
 {"id":"lookup","filter":"true","disabled":false,"conf":{"matchMode":"exact","matchType":"specific","reload":{"type":"never"},"file":"hosts.csv","inFields":[{"eventField":"host","lookupField":"hostname"}],"outFields":[{"lookupField":"owner","eventField":"owner"}],"addToEvent":false,"ignoreCase":false}},
 {"id":"chain","filter":"true","disabled":false,"conf":{"processor":"inner"}},
 {"id":"eval","filter":"true","disabled":false,"conf":{"add":[{"disabled":false,"name":"outer_after","value":"true"}]}}]}}'

post POST "$P/pipelines" '{"id":"mid__leaf__deep","conf":{"output":"default","streamtags":[],"functions":[
 {"id":"eval","filter":"true","disabled":false,"conf":{"add":[{"disabled":false,"name":"deep","value":"1"}]}}]}}'

# 5. pack route table (a new pack already has a route table with id "default")
post PATCH "$P/routes/default" '{"id":"default","routes":[{"id":"all","name":"all","final":true,"disabled":false,"pipeline":"outer","description":"","enableOutputExpression":false,"filter":"true","clones":[],"output":"default"}]}'

# 6. export
mkdir -p "$(dirname "$OUT")"
curl -sf "$API/packs/reference/export?mode=merge" -H "$AUTH" -o "$OUT"
tar tzf "$OUT" >/dev/null || { echo "export is not a valid tar.gz" >&2; exit 1; }
echo "wrote $OUT"
