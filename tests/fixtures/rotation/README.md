# Rotation test key

A second RS256 key pair, test-only: the tests sign with it to stand in for an engine's new
signing key during a rotation. `private-pkcs1.pem` is the same private key in PKCS#1 form, used
to check that the relay refuses a private key where a public one belongs. None of these sign
anything outside tests; never configure them in a real engine or relay.
