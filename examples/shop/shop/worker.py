"""Background worker: every 2 s, records a job in postgres and ticks redis."""

import os
import time

import psycopg
import redis

if __name__ == "__main__":
    r = redis.Redis.from_url(os.environ["REDIS_URL"])
    with psycopg.connect(os.environ["DATABASE_URL"], autocommit=True) as conn:
        print("worker started", flush=True)
        while True:
            conn.execute("INSERT INTO jobs DEFAULT VALUES")
            r.incr("worker:ticks")
            time.sleep(2)
