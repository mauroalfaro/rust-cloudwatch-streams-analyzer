# rust-cloudwatch-streams-analyzer

Small focused CLI to work with AWS CloudWatch Logs from the terminal. It can fetch logs for a time range, tail live logs, and run Logs Insights queries. It can pipe the output into other tools or use the built‑in JSON lines format.

## Local Setup
- Prereqs: recent Rust toolchain (`rustup`)
- AWS credentials: the default provider chain works (env vars, `~/.aws/credentials`, SSO)
- Permissions: `logs:FilterLogEvents`, `logs:GetLogEvents`, `logs:StartQuery`, `logs:GetQueryResults`, `logs:DescribeLogGroups`, `logs:DescribeLogStreams`

Config flags:
- `--region` to set the AWS region (falls back to AWS defaults)
- `--profile` to pick a named profile from `~/.aws/config`
- `--format {text,json}` unified output (or legacy per-command `--json`)
- `--quiet` to hide progress spinners

## Usage
```
# Fetch logs from a group in the past hour, plain TSV
cargo run -- fetch --group /aws/lambda/my-func --start -1h

# Fetch logs from specific streams and filter pattern, NDJSON
cargo run -- --region us-east-1 fetch --group /aws/elb/access \
  --stream app/my-elb/abcd1234 --filter "5xx" --start -30m --format json

# Tail a group and follow, NDJSON output
cargo run -- tail --group /aws/lambda/my-func --format json

# Logs Insights query across groups
cargo run -- insights --group /aws/eks/cluster1 --group /aws/eks/cluster2 \
  --query "fields @timestamp, @message | filter @message like /ERROR/ | stats count() by bin(5m)" \
  --start -3h --json
```

Time arguments:
- Absolute RFC3339: `2024-01-01T00:00:00Z`
- Relative: `-15m`, `-2h`, `-1d`
- Milliseconds since epoch

## Output
- Default: tab‑separated `timestamp\tstream\tmessage` (newlines in message are squashed)
- With `--json`: NDJSON (`{"timestamp": 1699999999999, "stream": "...", "message": "..."}`)

## JSON Examples
`fetch --group /aws/elb/access --start -15m --json`:
```
{"timestamp": 1712345678901, "stream": "app/my-elb/abcd1234", "message": "GET / 200 0.001"}
{"timestamp": 1712345679901, "stream": "app/my-elb/abcd1234", "message": "GET /health 200 0.000"}
```

`tail --group /aws/lambda/my-func --json` (first lines):
```
{"timestamp": 1712345680001, "stream": "2024/10/16/[$LATEST]xyz", "message": "START RequestId=..."}
{"timestamp": 1712345680501, "stream": "2024/10/16/[$LATEST]xyz", "message": "END RequestId=..."}
```

`insights --group /aws/eks/cluster --query "stats count() by bin(5m)" --start -1h --format json` (rows as objects):
```
{"@timestamp":"2024-10-16T12:00:00Z","count":"120"}
{"@timestamp":"2024-10-16T12:05:00Z","count":"98"}
```

## Docker
This can be run in a container to avoid installing toolchains.

Build:
```
docker build -t rust-cloudwatch-streams-analyzer .
```

Run with AWS credentials from the environment:
```
docker run --rm -it \
  -e AWS_ACCESS_KEY_ID -e AWS_SECRET_ACCESS_KEY -e AWS_SESSION_TOKEN -e AWS_REGION \
  rust-cloudwatch-streams-analyzer \
  fetch --group /aws/lambda/my-func --start -15m --json
```

Alternatively mount `~/.aws` for profiles:
```
docker run --rm -it -v %UserProfile%\.aws:/root/.aws:ro \
  rust-cloudwatch-streams-analyzer \
  --profile default --region us-east-1 fetch --group /aws/elb/access --start -30m
```
On Linux/macOS, replace the volume path with `~/.aws:/root/.aws:ro`.

## Docker Compose
The project has a docker-compose file so the CLI can be executed without installing Rust.

By default it forwards AWS env creds and mounts `~/.aws` for profiles.

Examples:
```
# Fetch with env creds
docker compose run --rm cli fetch --group /aws/lambda/my-func --start -15m --json

# Use a profile and region
docker compose run --rm cli --profile default --region us-east-1 tail --group /aws/elb/access --json
```

## Notes
- For large ranges, CloudWatch paginates; the CLI follows `nextToken` until all pages are printed
- `tail` keeps polling; stop with Ctrl+C
- You can pipe NDJSON into `jq` or other tools for further processing


Notes:
- On Linux/macOS, `HOME` is picked up automatically for the mount.
- On Windows, you should either set `COMPOSE_CONVERT_WINDOWS_PATHS=1` and ensure `HOME` is defined, or replace the volume in `docker-compose.yml` with `${USERPROFILE}\\.aws:/root/.aws:ro`.
