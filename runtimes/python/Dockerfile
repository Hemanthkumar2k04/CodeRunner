FROM python:3.12-slim AS base

# Install pip packages using prebuilt wheels (no compilation needed)
RUN pip install --no-cache-dir \
    numpy \
    pandas \
    matplotlib \
    ipykernel \
    pillow \
    scikit-learn \
    scipy \
    seaborn \
    && rm -rf /root/.cache/pip /tmp/*

# Create non-root user. It must own /app to save files there. WORKDIR alone does not
# ensure that: Docker's legacy builder, which the Compose backend uses, makes root the owner.
RUN useradd -m runner && mkdir /app && chown runner:runner /app
USER runner
WORKDIR /app
