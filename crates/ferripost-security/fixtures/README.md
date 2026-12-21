# Synthetic S/MIME fixtures

The security tests use OpenSSL with the legacy provider to exercise both current
and older PKCS#12 imports. The test process runs [generate.sh](generate.sh)
once inside a temporary directory, loads the test cases into memory and drops
the directory. All identities use reserved example addresses. No generated
certificates, keys or messages belong in the repository.

On macOS, install Homebrew OpenSSL and put its bin directory first on PATH.
See the [development guide](../../../README.md#development).
