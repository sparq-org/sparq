# syntax=docker/dockerfile:1
# Confidential Space evaluation image. NOT YET RUN on a Confidential VM.
# All configuration is baked in, so the image digest that the key policy names
# covers it. The launcher refuses operator changes to the command, environment,
# capabilities, cgroup access, mounts and log redirection. Other launcher metadata
# (shared-memory size, non-root mode, extra service accounts) stays the operator's.
#
# SERVER_IMAGE is crates/sparq-lws-core/Dockerfile built with
# --build-arg CARGO_FLAGS="--features crypt", named by digest.
ARG SERVER_IMAGE
FROM ${SERVER_IMAGE} AS server

# Tag: gcr.io/distroless/python3-debian12:nonroot
FROM gcr.io/distroless/python3-debian12:nonroot@sha256:7d1042ce588ab97019fe95c24ffca7bc5a82ccdac572511d5e09bda4435c89c5
COPY --from=server /usr/local/bin/sparq-lws-core /usr/local/bin/sparq-lws-core
COPY --from=server --chown=65532:65532 /data /data
COPY attested_kek.py /usr/local/lib/sparq/attested_kek.py

ARG BASE_URL
ARG TRUSTED_ISSUER
ARG WIF_PROVIDER
ARG KMS_KEY
ARG KEK_BUCKET
# "never" keeps server output inside the VM. "always" is for synthetic-data
# debugging only and produces a different image digest.
ARG LOG_REDIRECT=never
LABEL "tee.launch_policy.allow_cmd_override"="false" \
      "tee.launch_policy.allow_env_override"="" \
      "tee.launch_policy.log_redirect"="${LOG_REDIRECT}"
ENV SOLID_SERVER_BIND=0.0.0.0:3000 \
    SOLID_SERVER_DATA_DIR=/data \
    SOLID_SERVER_BASE_URL=${BASE_URL} \
    SOLID_SERVER_TRUSTED_ISSUER=${TRUSTED_ISSUER} \
    SPARQ_CS_WIF_PROVIDER=${WIF_PROVIDER} \
    SPARQ_CS_KMS_KEY=${KMS_KEY} \
    SPARQ_CS_KEK_BUCKET=${KEK_BUCKET}
EXPOSE 3000
USER 65532:65532
ENTRYPOINT ["/usr/bin/python3", "-I", "/usr/local/lib/sparq/attested_kek.py"]
