### Notes

- CI: the OS smoke lane's Java step retries a Maven Central artifact-transfer failure (HTTP 429 on a shared runner IP) up to four times instead of failing the lane. No product change.
