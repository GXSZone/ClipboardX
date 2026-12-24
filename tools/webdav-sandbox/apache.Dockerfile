FROM httpd:2.4
RUN mkdir -p /usr/local/apache2/dav /usr/local/apache2/var \
    && chown -R www-data:www-data /usr/local/apache2/dav /usr/local/apache2/var \
    && htpasswd -bc /usr/local/apache2/conf/dav.passwd cbx cbx-sandbox \
    && sed -i \
      -e 's/^#LoadModule dav_module/LoadModule dav_module/' \
      -e 's/^#LoadModule dav_fs_module/LoadModule dav_fs_module/' \
      -e 's/^#LoadModule auth_basic_module/LoadModule auth_basic_module/' \
      /usr/local/apache2/conf/httpd.conf \
    && printf '%s\n' \
      'DavLockDB /usr/local/apache2/var/DavLock' \
      'Alias /dav /usr/local/apache2/dav' \
      '<Directory /usr/local/apache2/dav>' \
      '  Dav On' \
      '  AuthType Basic' \
      '  AuthName "cbx"' \
      '  AuthUserFile /usr/local/apache2/conf/dav.passwd' \
      '  Require valid-user' \
      '</Directory>' >> /usr/local/apache2/conf/httpd.conf
