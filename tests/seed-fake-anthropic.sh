# Shared by the shell harnesses that start a fresh fake-Anthropic runtime.
seed_fake_anthropic() {
  local admin_url="http://127.0.0.1:$1/admin/v1/upstreams" token=$2 fake_port=$3 output=$4
  local body code etag id
  body='{"name":"fake_anthropic","kind":"anthropic_api_key"}'
  code=$(curl -sS -D "$output/admin-upstream.headers" -o "$output/admin-upstream.json" \
    -w '%{http_code}' -X POST -H "Authorization: Bearer $token" \
    -H 'content-type: application/json' --data "$body" "$admin_url") || return 1
  if [ "$code" != '201' ]; then
    printf 'create upstream expected HTTP 201, got %s\n' "$code" >&2
    return 1
  fi
  etag=$(awk 'tolower($1) == "etag:" { sub(/\r$/, "", $2); print $2; exit }' "$output/admin-upstream.headers")
  id=$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["id"])' "$output/admin-upstream.json") || return 1
  [ -n "$etag" ] && [ -n "$id" ] || return 1
  body=$(printf '{"api_key_value":"sk-ant-test","base_url":"http://127.0.0.1:%s"}' "$fake_port")
  code=$(curl -sS -o "$output/admin-upstream-key.json" -w '%{http_code}' -X PUT \
    -H "Authorization: Bearer $token" -H "If-Match: $etag" \
    -H 'content-type: application/json' --data "$body" \
    "$admin_url/$id/api-key") || return 1
  if [ "$code" != '200' ]; then
    printf 'install upstream key expected HTTP 200, got %s\n' "$code" >&2
    return 1
  fi
}
