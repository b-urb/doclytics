FROM rust:1.94

WORKDIR /usr/doclytics
COPY . .
ARG VERSION=0.0.0
RUN cargo install cargo-edit
RUN cargo set-version ${VERSION}

RUN cargo install --path .


CMD ["doclytics"]