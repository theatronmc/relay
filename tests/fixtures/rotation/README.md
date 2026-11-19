# Rotation test key

A second RS256 key pair, test-only: the tests sign with it to stand in for an engine's new
signing key during a rotation. It signs nothing outside tests; never configure it in a real
engine or relay.
