# 在專案根目錄執行：docker build -f crates/shosai-web/Dockerfile -t shosai-web .
FROM rust:1-slim-trixie AS build
WORKDIR /src
COPY . .
RUN cargo build --release --locked -p shosai-web

FROM debian:trixie-slim
COPY --from=build /src/target/release/shosai-web /usr/local/bin/
# 不用 root 執行。可以用 compose 的 user 或 --user 換成別的帳號，只要它讀得到 /books、寫得進 /data
USER 1000:1000
EXPOSE 8080
ENTRYPOINT ["shosai-web", "/books", "--data", "/data", "--listen", "0.0.0.0:8080"]
