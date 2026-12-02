# FlightLens next to the operations server, installed from PyPI (web UI bundled).
FROM python:3.13-slim
ARG FLIGHTLENS_VERSION=1.4.1
ENV PYTHONDONTWRITEBYTECODE=1 PYTHONUNBUFFERED=1
RUN pip install --no-cache-dir "flightlens==${FLIGHTLENS_VERSION}" \
    && useradd --system --uid 10001 --no-create-home flightlens \
    && mkdir /data && chown flightlens /data
USER flightlens
ENV FLIGHTLENS_DATA=/data FLIGHTLENS_LOG_FORMAT=json
VOLUME ["/data"]
EXPOSE 8000
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s \
    CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:8000/api/health', timeout=3)" || exit 1
CMD ["flightlens", "serve", "--host", "0.0.0.0", "--port", "8000"]
