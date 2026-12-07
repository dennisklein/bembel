# frozen_string_literal: true

name 'bembel'
maintainer 'Bembel contributors'
maintainer_email 'bembel@example.org'
license 'Apache-2.0'
description 'The Ohai plugin bembel and the helper bembel_data! for node data from Bembel'
version '0.1.0'
chef_version '>= 18.0'
source_url 'https://github.com/dennisklein/bembel'
issues_url 'https://github.com/dennisklein/bembel/issues'

%w(redhat centos rocky almalinux debian ubuntu suse opensuseleap).each do |platform|
  supports platform
end
