# Run from the release workspace against the actual Windows ZIP in dist.
require "digest"
require "yaml"

files = Dir.glob("#{ARGV.fetch(0)}/manifests/**/*.yaml")
docs = files.map { |file| YAML.safe_load(File.read(file)) }
types = docs.map { |doc| doc.fetch("ManifestType") }
abort "Incomplete WinGet submission" unless types.sort == %w[defaultLocale installer version]
%w[PackageIdentifier PackageVersion ManifestVersion].each do |field|
  abort "Inconsistent #{field}" unless docs.map { |doc| doc.fetch(field) }.uniq.one?
end

installer = docs.find { |doc| doc["ManifestType"] == "installer" }
x64 = installer.fetch("Installers").find { |entry| entry["Architecture"] == "x64" }
zip = File.join("dist", File.basename(x64.fetch("InstallerUrl")))
abort "Wrong WinGet checksum" unless Digest::SHA256.file(zip).hexdigest.upcase == x64.fetch("InstallerSha256")
aliases = installer.fetch("NestedInstallerFiles")
commands = aliases.map { |entry| entry.fetch("PortableCommandAlias") }.sort
abort "Unexpected command aliases" unless commands == %w[verlet verlet-desktop verletd]
abort "Inconsistent WinGet commands" unless commands == installer.fetch("Commands").sort
aliases.each do |entry|
  file = entry.fetch("RelativeFilePath")
  abort "Wrong executable for #{file}" unless file == "#{entry.fetch('PortableCommandAlias')}.exe"
  abort "Missing #{file} in #{zip}" unless system("unzip", "-tqq", zip, file)
end
