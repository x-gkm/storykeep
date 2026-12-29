# Deploying Storykeep

`compose.yaml` runs everything on one machine: Caddy (HTTPS), the server with the client
embedded, Postgres 18 and SeaweedFS for the images. Only ports 80 and 443 are public.

## First time

Needs Docker with Compose, and for a public site a domain whose A/AAAA record points at the
machine, with ports 80 and 443 open.

```sh
cp .env.example .env    # fill in both secrets and SITE_ADDRESS
docker compose up -d --build
docker compose logs -f app
```

With `SITE_ADDRESS=localhost` it runs on your own machine at https://localhost, with a
certificate the browser warns about.

Building compiles Bevy: it takes a while, several GB of disk and about 4 GB of memory. For a
small server build elsewhere (same CPU architecture), push the image to a registry, set
`STORYKEEP_IMAGE` in `.env` on the server, and run `docker compose pull app` and
`docker compose up -d --no-build`.

## Settings that matter in public

- `COOKIE_SECURE`: the session cookie is only sent over HTTPS. On by default unless the
  server listens on localhost only.
- `TRUST_PROXY`: rate limits count the last address in `X-Forwarded-For`. Only turn it on
  when the server can't be reached except through the proxy; leave it off behind a proxy and
  all visitors share one limit.
- `POSTGRES_PASSWORD` only takes effect when the database is first created.
- Run one `app` only: live updates and rate limits are kept in its memory.

## Updating and backing up

Database migrations run when the server starts. Back up both the database and the images:

```sh
docker compose exec -T db pg_dump -U storykeep storykeep | gzip > storykeep.sql.gz
docker compose stop s3
docker run --rm -v storykeep_images:/data:ro -v "$PWD":/out debian:trixie-slim \
  tar -czf /out/storykeep-images.tar.gz -C /data .
docker compose start s3

git pull && docker compose up -d --build
```

`docker compose down` keeps the data; `docker compose down -v` deletes all of it.

## Only Postgres, for development

`docker compose up -d db`, then
`psql postgresql://storykeep:<password>@127.0.0.1:5432/storykeep`.
