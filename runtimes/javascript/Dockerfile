FROM node:18-alpine

# Create non-root user. It must own /app to save files there. WORKDIR alone does not
# ensure that: Docker's legacy builder, which the Compose backend uses, makes root the owner.
RUN adduser -D runner && mkdir /app && chown runner:runner /app
USER runner
WORKDIR /app
