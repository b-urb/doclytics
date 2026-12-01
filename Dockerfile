FROM rust:1.100

WORKDIR /usr/doclytics
COPY . .
ARG VERSION=0.0.0
RUN sed -i "0,/^version = .*/s//version = \"${VERSION}\"/" Cargo.toml

RUN cargo install --path .


CMD ["doclytics"]