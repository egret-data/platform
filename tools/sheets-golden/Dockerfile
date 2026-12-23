# LibreOffice oracle for the Egret Sheets formula goldens (spec S2-14, decision O3).
# Generation-time only: CI never builds or runs this image; the recalculated TSV files are committed.
# Both the base image digest and the LibreOffice package version are pinned so a rebuild gives the same engine.
# If the pinned package leaves the Debian mirror, point APT at snapshot.debian.org for the same version
# rather than bumping it; a bump means regenerating every golden and reviewing the diff.
FROM debian:trixie-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979

ARG LO_VERSION=4:26.8.3.1-0+deb13u1

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      "libreoffice-calc-nogui=${LO_VERSION}" \
      "libreoffice-core-nogui=${LO_VERSION}" \
      "python3-uno=${LO_VERSION}" \
 && rm -rf /var/lib/apt/lists/*

# en-US behaviour for TEXT(), month names and number parsing; UTC so nothing depends on the host clock zone.
ENV LANG=C.UTF-8 LC_ALL=C.UTF-8 TZ=UTC HOME=/tmp/lo-home

COPY recalc.py /opt/sheets-golden/recalc.py
WORKDIR /work
ENTRYPOINT ["python3", "-I", "/opt/sheets-golden/recalc.py"]
