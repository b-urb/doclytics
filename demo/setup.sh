#!/usr/bin/env bash
# Seeds the throwaway paperless from compose.yaml and prints exports for demo.tape.
set -euo pipefail
cd "$(dirname "$0")"
URL=http://localhost:8077
until curl -sf "$URL/api/" -o /dev/null -u demo:demo; do sleep 2; done
TOKEN=$(curl -sf -X POST "$URL/api/token/" -d username=demo -d password=demo | jq -r .token)
H=(-H "Authorization: Token $TOKEN")
for f in tagged:boolean title:string topic:string sender:string recipient:string urgency:string category:string; do
  curl -sf "${H[@]}" "$URL/api/custom_fields/?name__iexact=${f%%:*}" | jq -e '.count > 0' >/dev/null ||
    curl -sf "${H[@]}" -H 'Content-Type: application/json' "$URL/api/custom_fields/" \
      -d "{\"name\":\"${f%%:*}\",\"data_type\":\"${f#*:}\"}" >/dev/null
done
if [ "$(curl -sf "${H[@]}" "$URL/api/documents/" | jq .count)" = 0 ]; then
  curl -sf "${H[@]}" -F document=@invoice.txt -F title=invoice "$URL/api/documents/post_document/" >/dev/null
  until [ "$(curl -sf "${H[@]}" "$URL/api/documents/" | jq .count)" = 1 ]; do sleep 2; done
fi
ID=$(curl -sf "${H[@]}" "$URL/api/documents/" | jq '.results[0].id')
curl -sf "${H[@]}" -X PATCH -H 'Content-Type: application/json' "$URL/api/documents/$ID/" -d '{"custom_fields":[]}' >/dev/null
echo "export DOC=$ID PAPERLESS_BASE_URL=$URL PAPERLESS_TOKEN=$TOKEN"
