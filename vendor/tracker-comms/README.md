This package is a dependency of [rqbit](https://github.com/ikatson/rqbit) torrent client.
It can be used by itself too. See more [at the rqbit Github page](https://github.com/ikatson/rqbit).

## HF Torrent changes

This is librqbit-tracker-comms 9.1.0 from crates.io, upstream revision
4309d38769ef93f6ee4f01a1ab147009a197fa8f, licensed under Apache-2.0.
HF Torrent adds a task-scoped monitor for live tracker selection and reporting
the outcome of real HTTP/HTTPS and UDP announces. See src/monitor.rs and
the changes in src/lib.rs and src/tracker_comms.rs.
