FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
      nginx-light libnginx-mod-http-dav-ext apache2-utils \
    && rm -rf /var/lib/apt/lists/* \
    && mkdir -p /srv/dav /var/lib/nginx/body && chown -R www-data:www-data /srv/dav /var/lib/nginx \
    && htpasswd -bc /etc/nginx/dav.passwd cbx cbx-sandbox \
    && printf '%s\n' \
      'server {' \
      '  listen 80;' \
      '  client_max_body_size 64m;' \
      '  location /dav/ {' \
      '    alias /srv/dav/;' \
      '    auth_basic "cbx";' \
      '    auth_basic_user_file /etc/nginx/dav.passwd;' \
      '    dav_methods PUT DELETE MKCOL COPY MOVE;' \
      '    dav_ext_methods PROPFIND OPTIONS;' \
      '    create_full_put_path on;' \
      '    autoindex on;' \
      '  }' \
      '}' > /etc/nginx/sites-enabled/default
CMD ["nginx", "-g", "daemon off;"]
