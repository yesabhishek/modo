#!/usr/bin/env bash
# Regenerate docs/media (the README's screenshots and tour) from a demo project
# made on the spot. Needs ffmpeg. macOS or Linux, with a display.
set -euo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
demo="$work/demo"
mkdir -p "$demo/src/api" "$work/config"

commit() {
  git -C "$demo" add -A
  git -C "$demo" -c user.name=Demo -c user.email=demo@example.com \
    -c commit.gpgsign=false commit -qm "$1"
}

git init -q -b main "$demo"
cat > "$demo/README.md" <<'END'
# Demo service

A small HTTP service that answers health checks.
END
cat > "$demo/src/main.rs" <<'END'
mod api;
use std::time::Instant;

fn main() {
    let started = Instant::now();
    let server = api::Server::new("127.0.0.1:8080");
    println!("listening on {}", server.address());
    server.run();
    println!("ran for {:?}", started.elapsed());
}
END
cat > "$demo/src/api/mod.rs" <<'END'
//! A tiny HTTP API used by the demo.
pub struct Server {
    address: String,
}

impl Server {
    pub fn new(address: &str) -> Self {
        Self { address: address.to_owned() }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn run(&self) {
        // Accept connections until interrupted.
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
        }
    }
}
END
commit "Initial service"

git -C "$demo" switch -qc agent/rate-limits
cat >> "$demo/README.md" <<'END'

## Limits

Requests above 100 per burst wait for the token bucket to refill.
END
sed -i.bak 's/let server/let mut server/' "$demo/src/main.rs" && rm "$demo/src/main.rs.bak"
cat > "$demo/src/api/limits.rs" <<'END'
//! Token-bucket rate limiting, added by an agent.
use std::time::{Duration, Instant};

pub struct Bucket {
    capacity: f64,
    tokens: f64,
    per_second: f64,
    updated: Instant,
}

impl Bucket {
    pub fn new(capacity: u32, per_second: f64) -> Self {
        Self {
            capacity: capacity as f64,
            tokens: capacity as f64,
            per_second,
            updated: Instant::now(),
        }
    }

    /// Take one token, or report that the caller must wait.
    pub fn try_take(&mut self) -> bool {
        let elapsed = self.updated.elapsed().as_secs_f64();
        self.updated = Instant::now();
        self.tokens = (self.tokens + elapsed * self.per_second).min(self.capacity);
        if self.tokens < 1.0 {
            return false;
        }
        self.tokens -= 1.0;
        true
    }

    pub fn retry_after(&self) -> Duration {
        Duration::from_secs_f64((1.0 - self.tokens).max(0.0) / self.per_second)
    }
}
END
cat > "$demo/src/api/mod.rs" <<'END'
//! A tiny HTTP API used by the demo.
pub mod limits;

use limits::Bucket;
pub struct Server {
    address: String,
    bucket: Bucket,
}

impl Server {
    pub fn new(address: &str) -> Self {
        Self {
            address: address.to_owned(),
            bucket: Bucket::new(100, 20.0),
        }
    }

    pub fn address(&self) -> &str {
        &self.address
    }

    pub fn run(&mut self) {
        // Accept connections until interrupted, shedding load past the limit.
        loop {
            if !self.bucket.try_take() {
                std::thread::sleep(self.bucket.retry_after());
                continue;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}
END
commit "Add token-bucket rate limiting"
cat > "$work/bashrc" <<'END'
PS1='\[\e[32m\]➜\[\e[0m\]  \[\e[36m\]\W\[\e[0m\] '
END

cargo build --quiet --features capture --manifest-path "$root/Cargo.toml"
MODO_CONFIG_DIR="$work/config" MODO_TEMPORARY_SESSION=1 MODO_CAPTURE_THEME=light \
  BASH_SILENCE_DEPRECATION_WARNING=1 \
  MODO_CAPTURE_SHELL="/bin/bash --noprofile --rcfile $work/bashrc" \
  "$root/target/debug/modo" --capture "$work/frames" --scene tour "$demo"

still() {
  ffmpeg -v error -y -i "$work/frames/frame_$1.png" -vf scale=1600:-1:flags=lanczos \
    "$root/docs/media/$2.png"
}
still 005 palette
still 007 review
still 010 review-split
still 012 terminal-dark
still 014 search-paper
still 015 settings
(cd "$work/frames" && ffmpeg -v error -y -f concat -safe 0 -i frames.txt \
  -vf "fps=12.5,scale=1280:-1:flags=lanczos,split[a][b];[a]palettegen=max_colors=160[p];[b][p]paletteuse=dither=none:diff_mode=rectangle" \
  "$root/docs/media/tour.gif")
echo "Images written to docs/media/"
