"""The devbox build scheduler and its `devbox-job` client.

The scheduler (`devbox-scheduler`) runs on the box as the unprivileged
`builder` user. It owns a fixed number of build slots, a FIFO queue and
a free memory floor, and listens on a Unix socket. `devbox-job` is what
clients call over ssh to submit, follow and inspect jobs.
"""

__version__ = "0.1.0"
