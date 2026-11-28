"""One-shot migration: creates the schema the API and worker use."""

import os

import psycopg

if __name__ == "__main__":
    with psycopg.connect(os.environ["DATABASE_URL"], autocommit=True) as conn:
        conn.execute(
            "CREATE TABLE IF NOT EXISTS jobs (id serial PRIMARY KEY, at timestamptz DEFAULT now())"
        )
    print("migrated", flush=True)
