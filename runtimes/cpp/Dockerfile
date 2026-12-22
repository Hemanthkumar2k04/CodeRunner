FROM alpine:3.19

# Install only the GCC/G++ toolchain (~200MB vs ~1.2GB for gcc:12)
RUN apk add --no-cache g++ gcc musl-dev make

# Create non-root user. It must own /app to save files there. WORKDIR alone does not
# ensure that: Docker's legacy builder, which the Compose backend uses, makes root the owner.
RUN adduser -D runner && mkdir /app && chown runner:runner /app
USER runner
WORKDIR /app
