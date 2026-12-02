#!/usr/bin/env bash
# Prints the custom fields of document $DOC by name.
H="Authorization: Token $PAPERLESS_TOKEN"
names=$(curl -sf -H "$H" "$PAPERLESS_BASE_URL/api/custom_fields/" | jq '.results | map({(.id|tostring): .name}) | add' -c)
curl -sf -H "$H" "$PAPERLESS_BASE_URL/api/documents/$DOC/" |
  jq -r --argjson n "$names" '"\(.title): \(.custom_fields | length) custom fields", (.custom_fields[] | "  \($n[.field|tostring]): \(.value)")'
