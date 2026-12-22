FROM eclipse-temurin:17-jdk-alpine

# Pre-generate the Class Data Sharing (CDS) archive so every `java` invocation
# can memory-map standard-library metadata instead of parsing it from scratch.
# This shaves ~200-400ms off JVM startup.
RUN java -Xshare:dump 2>/dev/null || true

# Create non-root user. It must own /app to save files there. WORKDIR alone does not
# ensure that: Docker's legacy builder, which the Compose backend uses, makes root the owner.
RUN adduser -D runner && mkdir /app && chown runner:runner /app
USER runner
WORKDIR /app
