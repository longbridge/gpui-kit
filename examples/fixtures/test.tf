/*
  HelloWorld module demonstrating HCL / Terraform syntax highlighting
*/

terraform {
  required_version = ">= 1.6.0"
}

variable "name" {
  type        = string
  default     = "World"
  description = "Who to greet"
}

variable "extra_tags" {
  type    = map(string)
  default = {}
}

locals {
  enabled = true
  retries = 3
  ratio   = 0.75
  owner   = null
  tags    = { for k, v in var.extra_tags : lower(k) => v if v != "" }
}

# A resource with a nested block, a conditional and an interpolated string
resource "aws_instance" "web" {
  count         = local.enabled ? 2 : 0
  ami           = "ami-${var.name}"
  instance_type = "t3.micro"
  tags          = merge(local.tags, { Name = "hello-${count.index}" })

  lifecycle {
    create_before_destroy = true
  }

  user_data = <<-EOT
    echo "Hello, ${var.name}!"
  EOT
}

// Outputs use splat expressions
output "ids" {
  value = aws_instance.web[*].id
}
