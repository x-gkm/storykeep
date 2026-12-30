# Deploying Storykeep

Two ways: free, on Render and Supabase, or everything on a machine of your own.

## Free: Render + Supabase

Render runs the server (`render.yaml`, from the `Dockerfile`); Supabase holds the database and
the images. The free plans have limits: Render sleeps after 15 minutes without visitors and
takes about a minute to wake up, and Supabase pauses a project not used for a week (resume it
in its dashboard).

On Supabase, create a project (region Frankfurt, like the server), then:

1. **Turn the Data API off** (Integrations > Data API > Enable Data API). The app doesn't use
   it, and left on it can offer the tables, password hashes included, to anyone who has the
   project's public key.
2. Connect > Session pooler: copy the connection string, put in the database password and add
   `?sslmode=require` to the end. This is `DATABASE_URL`. (The direct connection is IPv6 only,
   and the transaction pooler has no prepared statements: neither works here.)
3. Storage > S3: the endpoint and region are `S3_ENDPOINT` and `S3_REGION`; a new access key
   gives `S3_ACCESS_KEY` and `S3_SECRET_KEY`. The server creates the bucket, a private one, when
   it first starts.

On Render: New > Blueprint, pick the repository and branch, and fill in those five values. The
first build compiles Bevy and can take an hour of the 500 free build minutes a month, so
later versions are only built when you ask: Manual Deploy in the service's page.

`sslmode=require` encrypts the connection but doesn't check who answers. To check that too, add
Supabase's certificate (Database settings > SSL) as a secret file on Render and use
`?sslmode=verify-full&sslrootcert=/etc/secrets/<file>`.

## Your own machine

`compose.yaml` runs everything on one machine: Caddy (HTTPS), the server with the client
embedded, Postgres 18 and SeaweedFS for the images. Only ports 80 and 443 are public.

### First time

Needs Docker with Compose, and for a public site a domain whose A/AAAA record points at the
machine, with ports 80 and 443 open.

```sh
cp .env.example .env    # fill in both secrets and SITE_ADDRESS
docker compose up -d --build
docker compose logs -f app
```

To try it on your own machine, open http://localhost:3030: browsers trust `localhost` as it
is, so there is no certificate warning. (`APP_PORT` in `.env` changes the port; it can't be reached from
other machines.) With `SITE_ADDRESS=localhost` it runs on your own machine at https://localhost, with a
certificate the browser warns about.

Building compiles Bevy: it takes a while, several GB of disk and about 4 GB of memory. For a
small server build elsewhere (same CPU architecture), push the image to a registry, set
`STORYKEEP_IMAGE` in `.env` on the server, and run `docker compose pull app` and
`docker compose up -d --no-build`.

### Settings that matter in public

- `COOKIE_SECURE`: the session cookie is only sent over HTTPS. On by default unless the
  server listens on localhost only.
- `TRUST_PROXY`: rate limits count the last address in `X-Forwarded-For`. Only turn it on
  when the server can't be reached except through the proxy; leave it off behind a proxy and
  all visitors share one limit.
- `POSTGRES_PASSWORD` only takes effect when the database is first created.
- Run one `app` only: live updates and rate limits are kept in its memory.

### Updating and backing up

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

### Only Postgres, for development

`docker compose up -d db`, then
`psql postgresql://storykeep:<password>@127.0.0.1:5432/storykeep`.

## Somebody forgot their password

There is no e-mail to send a link to. Whoever runs the server gives them a new password, which
they change under Menu → My account:

    docker compose exec app storykeep-server reset-password THEIR_USERNAME

With Render (whose free plan has no shell) run it on your own machine against the hosted database:

    docker run --rm -e DATABASE_URL='THE_SUPABASE_ADDRESS' storykeep storykeep-server reset-password THEIR_USERNAME

Make sure it is really them who is asking.

## One server only

Live updates, who is in a box and the rate limits are kept in the server's memory. With two
servers people would miss each other's changes: run one. (To grow beyond that, send the events
through Postgres `LISTEN` / `NOTIFY`.)
